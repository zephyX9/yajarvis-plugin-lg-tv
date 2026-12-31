//! Протокол LG webOS (SSAP поверх WebSocket).
// ring без постквантовых алгоритмов: телевизору в домашней сети они и не предлагаются.
#![allow(deprecated)]
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, ClientConfig, DigitallySignedStruct, SignatureScheme, crypto::ring::default_provider};
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message};

pub const WSS_PORT: u16 = 3001;
pub const WS_PORT: u16 = 3000;

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type Ws = WebSocketStream<Box<dyn Io>>;

/// Сертификат телевизора самоподписанный: запоминаем отпечаток при сопряжении и потом сверяем.
#[derive(Debug)]
struct Pin {
    expect: Option<String>,
    seen: Mutex<Option<String>>,
}

fn lenient(r: Result<HandshakeSignatureValid, rustls::Error>) -> Result<HandshakeSignatureValid, rustls::Error> {
    // Старые прошивки выдают сертификат X.509 v1, который webpki не разбирает.
    match r {
        Err(rustls::Error::InvalidCertificate(e)) if !matches!(e, rustls::CertificateError::BadSignature) =>
            Ok(HandshakeSignatureValid::assertion()),
        other => other,
    }
}

impl ServerCertVerifier for Pin {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>,
        _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let hash: String = ring::digest::digest(&ring::digest::SHA256, cert).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        *self.seen.lock().unwrap() = Some(hash.clone());
        if self.expect.as_ref().is_some_and(|e| *e != hash) {
            return Err(rustls::Error::General("pin mismatch".into()));
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        lenient(rustls::crypto::verify_tls12_signature(m, c, d, &default_provider().signature_verification_algorithms))
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        lenient(rustls::crypto::verify_tls13_signature(m, c, d, &default_provider().signature_verification_algorithms))
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        default_provider().signature_verification_algorithms.supported_schemes()
    }
}

async fn open(ip: Ipv4Addr, secure: bool, path: &str, pin: Option<String>) -> Result<(Ws, Option<String>), String> {
    let port = if secure { WSS_PORT } else { WS_PORT };
    let work = async {
        let tcp = TcpStream::connect((ip, port)).await.map_err(|e| e.to_string())?;
        let mut seen = None;
        let io: Box<dyn Io> = if secure {
            let verifier = Arc::new(Pin { expect: pin, seen: Mutex::new(None) });
            let config = ClientConfig::builder_with_provider(Arc::new(default_provider()))
                .with_safe_default_protocol_versions().map_err(|e| e.to_string())?
                .dangerous().with_custom_certificate_verifier(verifier.clone()).with_no_client_auth();
            let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
                .connect(ServerName::IpAddress(std::net::IpAddr::V4(ip).into()), tcp).await
                .map_err(|e| if e.to_string().contains("pin mismatch") {
                    "сертификат телевизора изменился, нажмите «Подключить» заново".to_string()
                } else { e.to_string() })?;
            seen = verifier.seen.lock().unwrap().clone();
            Box::new(tls)
        } else {
            Box::new(tcp)
        };
        let scheme = if secure { "wss" } else { "ws" };
        let (ws, _) = client_async(format!("{scheme}://{ip}:{port}{path}"), io).await.map_err(|e| e.to_string())?;
        Ok::<_, String>((ws, seen))
    };
    timeout(Duration::from_millis(2500), work).await.map_err(|_| "телевизор не отвечает".to_string())?
}

async fn send(ws: &mut Ws, v: &Value) -> Result<(), String> {
    ws.send(Message::text(v.to_string())).await.map_err(|e| e.to_string())
}

async fn receive(ws: &mut Ws, wait: Duration) -> Result<Value, String> {
    let work = async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).map_err(|_| "непонятный ответ телевизора".to_string()),
                Some(Ok(Message::Close(_))) | None => return Err("телевизор закрыл соединение".into()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.to_string()),
            }
        }
    };
    timeout(wait, work).await.map_err(|_| "телевизор не ответил вовремя".to_string())?
}

#[derive(Clone, Default, Debug)]
pub struct Creds {
    pub key: Option<String>,
    pub cert: Option<String>,
}

pub struct Tv {
    ws: Ws,
    ip: Ipv4Addr,
    secure: bool,
    next: u64,
    pub creds: Creds,
}

pub const NOT_PAIRED: &str = "телевизор не сопряжён: нажмите «Подключить» в настройках плагина";

impl Tv {
    /// pairing = true: разрешено показать запрос на экране и ждать ответа человека.
    pub async fn connect(ip: Ipv4Addr, creds: &Creds, pairing: bool) -> Result<Tv, String> {
        if !pairing && creds.key.is_none() { return Err(NOT_PAIRED.into()); }
        let (ws, secure, cert) = match open(ip, true, "/", creds.cert.clone()).await {
            Ok((ws, cert)) => (ws, true, cert),
            // Сопряжённый по защищённому каналу телевизор по открытому не пробуем: там утёк бы ключ.
            Err(e) if creds.cert.is_some() => return Err(e),
            Err(_) => (open(ip, false, "/", None).await?.0, false, None),
        };
        let mut tv = Tv { ws, ip, secure, next: 0, creds: Creds { key: creds.key.clone(), cert } };
        let short = Duration::from_secs(3);
        send(&mut tv.ws, &json!({"type":"hello","id":"hello","payload":{}})).await?;
        receive(&mut tv.ws, short).await?;
        send(&mut tv.ws, &json!({"type":"request","id":"info","uri":"ssap://system/getSystemInfo","payload":{}})).await?;
        receive(&mut tv.ws, short).await?;
        tv.register(pairing).await?;
        Ok(tv)
    }

    async fn register(&mut self, pairing: bool) -> Result<(), String> {
        let base: Value = serde_json::from_str(include_str!("register.json")).map_err(|e| e.to_string())?;
        for signed in [true, false] {
            let mut payload = base.clone();
            if !signed {
                // новые прошивки отклоняют подписанный манифест
                let m = &mut payload["manifest"];
                let extra = m["signed"]["permissions"].as_array().cloned().unwrap_or_default();
                if let Some(all) = m["permissions"].as_array_mut() { all.extend(extra); }
                if let Some(o) = m.as_object_mut() { o.remove("signed"); o.remove("signatures"); }
            }
            if let Some(key) = &self.creds.key { payload["client-key"] = json!(key); }
            send(&mut self.ws, &json!({"type":"register","id":"register","payload":payload})).await?;
            let mut reply = receive(&mut self.ws, Duration::from_secs(3)).await?;
            if reply["type"] == "response" && reply["payload"]["pairingType"] == "PROMPT" {
                if !pairing { return Err(NOT_PAIRED.into()); }
                reply = receive(&mut self.ws, Duration::from_secs(60)).await?;
                if reply["type"] == "error" { return Err("на телевизоре отклонили подключение".into()); }
            }
            if reply["type"] == "registered" {
                if let Some(k) = reply["payload"]["client-key"].as_str() { self.creds.key = Some(k.into()); }
                return Ok(());
            }
        }
        Err("телевизор отклонил подключение".into())
    }

    pub async fn request(&mut self, uri: &str, payload: Value) -> Result<Value, String> {
        self.next += 1;
        let id = format!("r{}", self.next);
        send(&mut self.ws, &json!({"type":"request","id":id,"uri":format!("ssap://{uri}"),"payload":payload})).await?;
        loop {
            let reply = receive(&mut self.ws, Duration::from_secs(4)).await?;
            if reply["id"] != id.as_str() { continue; }
            let body = reply["payload"].clone();
            if reply["type"] == "error" || body["returnValue"] == false {
                let why = reply["error"].as_str().or(body["errorText"].as_str()).unwrap_or("отказ");
                return Err(format!("телевизор не выполнил команду: {}", why.chars().take(120).collect::<String>()));
            }
            return Ok(body);
        }
    }

    /// Кнопки пульта идут по отдельному сокету.
    pub async fn buttons(&mut self, names: &[&str]) -> Result<(), String> {
        let reply = self.request("com.webos.service.networkinput/getPointerInputSocket", json!({})).await?;
        let url = reply["socketPath"].as_str().ok_or("телевизор не дал канал пульта")?;
        let rest = url.split_once("://").map(|(_, r)| r).ok_or("неверный адрес пульта")?;
        let path = &rest[rest.find('/').ok_or("неверный адрес пульта")?..];
        // Хост и порт берём свои, чтобы телевизор не мог увести соединение на другой адрес.
        let (mut ws, _) = open(self.ip, self.secure, path, self.creds.cert.clone()).await?;
        for (i, name) in names.iter().enumerate() {
            if i > 0 { tokio::time::sleep(Duration::from_millis(250)).await; }
            ws.send(Message::text(format!("type:button\nname:{name}\n\n"))).await.map_err(|e| e.to_string())?;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = ws.close(None).await;
        Ok(())
    }
}
