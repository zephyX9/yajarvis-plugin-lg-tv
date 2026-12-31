//! Wake-on-LAN и поиск телевизора по SSDP.
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;

pub fn local(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || ip.is_loopback()
}

pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = s.trim().split([':', '-']).collect();
    if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) { return None; }
    let mut mac = [0; 6];
    for (out, p) in mac.iter_mut().zip(parts) { *out = u8::from_str_radix(p, 16).ok()?; }
    (mac != [0; 6]).then_some(mac)
}

pub async fn wake(macs: &[[u8; 6]], ip: Option<Ipv4Addr>) -> Result<(), String> {
    let socket = UdpSocket::bind("0.0.0.0:0").await.map_err(|e| e.to_string())?;
    socket.set_broadcast(true).map_err(|e| e.to_string())?;
    let mut targets = vec![Ipv4Addr::BROADCAST];
    if let Some(ip) = ip {
        let [a, b, c, _] = ip.octets();
        targets.push(Ipv4Addr::new(a, b, c, 255));
        targets.push(ip);
    }
    let mut sent = false;
    for _ in 0..3 {
        for mac in macs {
            let mut packet = vec![0xff; 6];
            for _ in 0..16 { packet.extend_from_slice(mac); }
            for t in &targets {
                sent |= socket.send_to(&packet, (*t, 9)).await.is_ok();
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    sent.then_some(()).ok_or_else(|| "не удалось отправить сигнал включения".into())
}

pub async fn discover() -> Result<Vec<Ipv4Addr>, String> {
    let socket = UdpSocket::bind("0.0.0.0:0").await.map_err(|e| e.to_string())?;
    let msg = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\n\
               ST: urn:lge-com:service:webos-second-screen:1\r\n\r\n";
    let to: SocketAddr = "239.255.255.250:1900".parse().unwrap();
    for _ in 0..2 { socket.send_to(msg.as_bytes(), to).await.map_err(|e| format!("поиск не удался: {e}"))?; }
    let mut found = Vec::new();
    let mut buf = [0; 2048];
    let until = tokio::time::Instant::now() + Duration::from_secs(3);
    while let Ok(Ok((n, from))) = tokio::time::timeout_at(until, socket.recv_from(&mut buf)).await {
        if let IpAddr::V4(ip) = from.ip()
            && local(ip) && !found.contains(&ip)
            && String::from_utf8_lossy(&buf[..n]).contains("webos-second-screen")
        {
            found.push(ip);
        }
    }
    Ok(found)
}
