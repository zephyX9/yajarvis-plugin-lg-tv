mod apps;
mod duck;
mod net;
mod parse;
mod tv;

use jarvis_plugin_sdk::{Map, Plugin, Response, Value, json, process};
use parse::{Action, Media, Opts};
use std::net::Ipv4Addr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tv::{Creds, Tv};

const STATE: &str = "state.json";

#[derive(Clone)]
struct Config {
    ip: String,
    mac: String,
    opts: Opts,
    aliases: Vec<(String, String)>,
    /// на сколько приглушать на время разговора, 0 — не приглушать
    duck: i64,
}

fn config(s: &Map<String, Value>) -> Config {
    let text = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let flag = |k: &str, d: bool| s.get(k).and_then(Value::as_bool).unwrap_or(d);
    Config {
        ip: text("ip"),
        mac: text("mac"),
        duck: s.get("duck").and_then(Value::as_f64).unwrap_or(10.0).clamp(0.0, 100.0) as i64,
        opts: Opts {
            short: flag("short_commands", false),
            apps: flag("apps_without_tv", true),
            step: s.get("volume_step").and_then(Value::as_f64).unwrap_or(3.0).clamp(1.0, 20.0) as i64,
        },
        aliases: s.get("aliases").and_then(Value::as_array).into_iter().flatten()
            .filter_map(|r| Some((r["phrase"].as_str()?.to_string(), r["app"].as_str()?.to_string())))
            .filter(|(p, a)| !p.trim().is_empty() && !a.trim().is_empty())
            .collect(),
    }
}

/// То, что переживает перезапуск: ключ сопряжения, отпечаток сертификата, MAC, найденный адрес.
#[derive(Clone, Default)]
struct Saved {
    creds: Creds,
    macs: Vec<String>,
    ip: String,
    /// приглушено сейчас: (было, поставили)
    duck: Option<(i64, i64)>,
}

fn load() -> Saved {
    let v: Value = std::fs::read(STATE).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let s = |k: &str| v[k].as_str().filter(|x| !x.is_empty()).map(str::to_string);
    Saved {
        creds: Creds { key: s("key"), cert: s("cert") },
        macs: v["macs"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_string)).collect(),
        ip: s("ip").unwrap_or_default(),
        duck: v["duck"][0].as_i64().zip(v["duck"][1].as_i64()),
    }
}

fn store(s: &Saved) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let v = json!({"key": s.creds.key, "cert": s.creds.cert, "macs": s.macs, "ip": s.ip, "duck": s.duck.map(|(a, b)| [a, b])});
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open("state.tmp")?;
        f.write_all(v.to_string().as_bytes())?;
        f.sync_all()?;
        std::fs::rename("state.tmp", STATE)
    };
    if let Err(e) = write() { eprintln!("lg-tv: не удалось сохранить состояние: {e}"); }
}

struct Core {
    config: RwLock<Config>,
    saved: RwLock<Saved>,
    conn: Mutex<Option<(Tv, Instant)>>,
    events: tokio::sync::mpsc::UnboundedSender<duck::Event>,
}

const OFF: &str = "Телевизор выключен или не отвечает по сети.";

impl Core {
    fn config(&self) -> Config { self.config.read().unwrap().clone() }

    fn ip(&self) -> Result<Ipv4Addr, String> {
        let cfg = self.config();
        let raw = if cfg.ip.is_empty() { self.saved.read().unwrap().ip.clone() } else { cfg.ip };
        if raw.is_empty() { return Err("укажите IP-адрес телевизора в настройках плагина".into()); }
        raw.parse::<Ipv4Addr>().ok().filter(|ip| net::local(*ip))
            .ok_or_else(|| "IP телевизора должен быть адресом домашней сети, например 192.168.1.50".into())
    }

    fn macs(&self) -> Vec<[u8; 6]> {
        let cfg = self.config();
        let manual: Vec<_> = net::parse_mac(&cfg.mac).into_iter().collect();
        if !manual.is_empty() { return manual; }
        self.saved.read().unwrap().macs.iter().filter_map(|m| net::parse_mac(m)).collect()
    }

    /// Готовое соединение: свежее переиспользуем, старое открываем заново.
    async fn link<'a>(&self, slot: &'a mut Option<(Tv, Instant)>) -> Result<&'a mut Tv, String> {
        if slot.as_ref().is_none_or(|(_, t)| t.elapsed() > Duration::from_secs(20)) {
            *slot = None;
            let creds = self.saved.read().unwrap().creds.clone();
            let tv = Tv::connect(self.ip()?, &creds, false).await?;
            *slot = Some((tv, Instant::now()));
        }
        let (tv, used) = slot.as_mut().unwrap();
        *used = Instant::now();
        Ok(tv)
    }

    async fn pair(&self) -> Result<(), String> {
        let ip = self.ip()?;
        let mut slot = self.conn.lock().await;
        *slot = None;
        // Явное подключение человеком: отпечаток берём заново.
        let creds = Creds { key: self.saved.read().unwrap().creds.key.clone(), cert: None };
        let mut tv = Tv::connect(ip, &creds, true).await?;
        let info = tv.request("com.webos.service.connectionmanager/getinfo", json!({})).await.unwrap_or_default();
        let macs: Vec<String> = ["wiredInfo", "wifiInfo"].iter()
            .filter_map(|k| info[k]["macAddress"].as_str().filter(|m| net::parse_mac(m).is_some()).map(str::to_string))
            .collect();
        {
            let mut s = self.saved.write().unwrap();
            s.creds = tv.creds.clone();
            if !macs.is_empty() { s.macs = macs; }
            s.ip = ip.to_string();
            store(&s);
        }
        *slot = Some((tv, Instant::now()));
        Ok(())
    }

    /// Ошибка «не выполнил» — старая прошивка без этого метода; остальные ошибки — связь потеряна.
    async fn power_state(tv: &mut Tv) -> Result<String, String> {
        match tv.request("com.webos.service.tvpower/power/getPowerState", json!({})).await {
            Ok(v) => Ok(v["state"].as_str().unwrap_or("Active").to_string()),
            Err(e) if e.starts_with("телевизор не выполнил") => Ok("Active".into()),
            Err(e) => Err(e),
        }
    }

    /// Проверка связи перед действием: оборванное старое соединение открываем заново.
    /// Команды, меняющие состояние, после этого не повторяются.
    async fn probe(&self, slot: &mut Option<(Tv, Instant)>) -> Result<String, String> {
        for attempt in 0..2 {
            let reused = slot.is_some();
            let result = match self.link(slot).await {
                Ok(tv) => Self::power_state(tv).await,
                Err(e) => Err(e),
            };
            match result {
                Ok(state) => return Ok(state),
                Err(e) => {
                    *slot = None;
                    if !reused || attempt == 1 { return Err(e); }
                }
            }
        }
        unreachable!()
    }

    fn standby(state: &str) -> bool {
        matches!(state, "Active Standby" | "Suspend" | "Power Off")
    }

    /// Включить и дождаться готовности.
    async fn wake(&self, slot: &mut Option<(Tv, Instant)>) -> Result<(), String> {
        let macs = self.macs();
        if macs.is_empty() { return Err("не знаю MAC-адрес телевизора: укажите его в настройках или подключите телевизор, пока он включён".into()); }
        net::wake(&macs, self.ip().ok()).await?;
        for _ in 0..12 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            *slot = None;
            if let Ok(state) = self.probe(slot).await && !Self::standby(&state) {
                return Ok(());
            }
        }
        Err("отправил сигнал, но телевизор не включился. Проверьте настройку «Включение по Wi-Fi»".into())
    }

    /// Ok(None) — приложения с таким названием нет.
    async fn run(&self, action: Action) -> Result<Option<String>, String> {
        use Action::*;
        let mut slot = self.conn.lock().await;
        self.ip()?;
        let paired = self.saved.read().unwrap().creds.key.is_some();
        if !paired { return Err(tv::NOT_PAIRED.into()); }
        let reachable = match self.probe(&mut slot).await {
            Ok(state) => !Self::standby(&state),
            Err(e) if e.contains("сертификат") || e.contains("отклонил") || e == tv::NOT_PAIRED => return Err(e),
            Err(_) => false,
        };
        if !reachable {
            match action {
                PowerOn | OpenApp(_) | Input(_) => self.wake(&mut slot).await?,
                PowerOff => return Ok(Some("Телевизор уже выключен или не отвечает.".into())),
                _ => return Ok(Some(OFF.into())),
            }
            if action == PowerOn { return Ok(Some("Телевизор включён.".into())); }
        }
        let result = self.act(self.link(&mut slot).await?, action).await;
        if result.is_err() { *slot = None; }
        result
    }

    async fn apps(tv: &mut Tv) -> Result<Vec<(String, String)>, String> {
        let v = tv.request("com.webos.applicationManager/listLaunchPoints", json!({})).await?;
        Ok(v["launchPoints"].as_array().into_iter().flatten()
            .filter_map(|a| Some((a["id"].as_str()?.to_string(), a["title"].as_str()?.to_string())))
            .collect())
    }

    async fn volume(tv: &mut Tv) -> Result<(i64, bool), String> {
        let v = tv.request("audio/getVolume", json!({})).await?;
        let s = if v["volumeStatus"].is_object() { &v["volumeStatus"] } else { &v };
        let muted = s["muteStatus"].as_bool().or(s["muted"].as_bool()).or(s["mute"].as_bool()).unwrap_or(false);
        Ok((s["volume"].as_i64().unwrap_or(-1), muted))
    }

    async fn act(&self, tv: &mut Tv, action: Action) -> Result<Option<String>, String> {
        use Action::*;
        let done = |s: &str| Ok(Some(s.to_string()));
        match action {
            PowerOn => {
                if Self::power_state(tv).await? == "Screen Off" {
                    tv.request("com.webos.service.tvpower/power/turnOnScreen", json!({})).await?;
                    return done("Включил экран.");
                }
                done("Телевизор уже включён.")
            }
            PowerOff => {
                // иначе телевизор запомнит приглушённую громкость
                self.unduck(tv).await;
                tv.request("system/turnOff", json!({})).await?; done("Выключаю телевизор.")
            }
            ScreenOff => { tv.request("com.webos.service.tvpower/power/turnOffScreen", json!({})).await?; done("Погасил экран.") }
            ScreenOn => { tv.request("com.webos.service.tvpower/power/turnOnScreen", json!({})).await?; done("Включил экран.") }
            Volume(delta) if self.ducked().is_some() => {
                // идёт разговор: меняем громкость, которая вернётся после него
                let new = self.retarget(|old| old + delta);
                done(&format!("Громкость телевизора {new}."))
            }
            VolumeSet(n) if self.ducked().is_some() => {
                let new = self.retarget(|_| i64::from(n));
                done(&format!("Громкость телевизора {new}."))
            }
            Volume(delta) => {
                let (now, _) = Self::volume(tv).await?;
                if now >= 0 {
                    let new = (now + delta).clamp(0, 100);
                    if tv.request("audio/setVolume", json!({"volume": new})).await.is_ok() {
                        return done(&format!("Громкость телевизора {new}."));
                    }
                }
                // внешняя акустика не даёт задать число, только шагать
                let uri = if delta > 0 { "audio/volumeUp" } else { "audio/volumeDown" };
                for _ in 0..delta.unsigned_abs().min(20) { tv.request(uri, json!({})).await?; }
                done(if delta > 0 { "Сделал громче." } else { "Сделал тише." })
            }
            VolumeSet(n) => { tv.request("audio/setVolume", json!({"volume": n.min(100)})).await?; done(&format!("Громкость телевизора {n}.")) }
            Mute(on) => { tv.request("audio/setMute", json!({"mute": on})).await?; done(if on { "Выключил звук на телевизоре." } else { "Включил звук на телевизоре." }) }
            OpenApp(name) => {
                let apps = Self::apps(tv).await?;
                let Some((id, title)) = apps::find(&name, &apps, &self.config().aliases) else { return Ok(None) };
                tv.request("system.launcher/launch", json!({"id": id})).await?;
                done(&format!("Открываю {title}."))
            }
            CloseApp => {
                let now = tv.request("com.webos.applicationManager/getForegroundAppInfo", json!({})).await?;
                let id = now["appId"].as_str().unwrap_or("");
                if id.is_empty() { return done("Сейчас нечего закрывать."); }
                tv.request("system.launcher/close", json!({"id": id})).await?;
                done("Закрыл приложение.")
            }
            Media(m) => {
                // кнопки пульта понимают и те приложения, что игнорируют media.controls
                let key = match m { self::Media::Play => "PLAY", self::Media::Pause => "PAUSE", self::Media::Stop => "STOP",
                    self::Media::Forward => "FASTFORWARD", self::Media::Rewind => "REWIND" };
                tv.buttons(&[key]).await?;
                done(match m { self::Media::Play => "Продолжаю.", self::Media::Pause => "Пауза.", self::Media::Stop => "Остановил.",
                    self::Media::Forward => "Мотаю вперёд.", self::Media::Rewind => "Мотаю назад." })
            }
            Seek(sec) => {
                // точной перемотки в протоколе нет: в YouTube и Netflix стрелка сдвигает на 10 секунд
                let presses = ((sec.abs() + 5) / 10).clamp(1, 30) as usize;
                tv.buttons(&vec![if sec > 0 { "RIGHT" } else { "LEFT" }; presses]).await?;
                done(if sec > 0 { "Перемотал вперёд." } else { "Перемотал назад." })
            }
            Input(id) => {
                tv.request("tv/switchInput", json!({"inputId": id})).await?;
                done(&format!("Переключил на {}.", id.replace('_', " ")))
            }
            Button(key, n) => { tv.buttons(&vec![key; n.clamp(1, 20) as usize]).await?; done("Готово.") }
            ChannelStep(d) => { tv.request(if d > 0 { "tv/channelUp" } else { "tv/channelDown" }, json!({})).await?; done("Переключил канал.") }
            Channel(n) => { tv.request("tv/openChannel", json!({"channelNumber": n.to_string()})).await?; done(&format!("Канал {n}.")) }
            Text(t) => {
                tv.request("com.webos.service.ime/insertText", json!({"text": t, "replace": 0})).await?;
                done("Напечатал.")
            }
            StatusPower => done(if Self::power_state(tv).await? == "Screen Off" { "Телевизор включён, но экран погашен." } else { "Телевизор включён." }),
            StatusVolume => {
                let (v, muted) = self.heard(tv).await?;
                done(&match (v, muted) {
                    (v, _) if v < 0 => "Телевизор не сообщает громкость: звук идёт на внешнее устройство.".to_string(),
                    (v, true) => format!("Звук на телевизоре выключен, громкость {v}."),
                    (v, false) => format!("Громкость телевизора {v}."),
                })
            }
            StatusApp => done(&format!("На телевизоре открыто: {}.", Self::current(tv).await?)),
            StatusAll => {
                let app = Self::current(tv).await?;
                let (v, muted) = self.heard(tv).await?;
                let sound = if muted { "звук выключен".to_string() } else if v < 0 { "звук на внешнем устройстве".into() } else { format!("громкость {v}") };
                done(&format!("Телевизор включён, открыто: {app}, {sound}."))
            }
        }
    }

    async fn current(tv: &mut Tv) -> Result<String, String> {
        let now = tv.request("com.webos.applicationManager/getForegroundAppInfo", json!({})).await?;
        let id = now["appId"].as_str().unwrap_or("").to_string();
        if let Some(n) = id.strip_prefix("com.webos.app.hdmi") { return Ok(format!("вход HDMI {n}")); }
        if id.is_empty() { return Ok("главный экран".into()); }
        Ok(Self::apps(tv).await?.into_iter().find(|a| a.0 == id).map(|a| a.1).unwrap_or(id))
    }
}

/// Выполняет действие в фоне и ждёт не дольше бюджета ядра: превышение таймаута убило бы процесс.
async fn within(core: &Arc<Core>, action: Action, budget: Duration) -> Option<Result<Option<String>, String>> {
    let core = core.clone();
    let task = tokio::spawn(async move {
        let r = core.run(action).await;
        if let Err(e) = &r { eprintln!("lg-tv: {e}"); }
        r
    });
    match tokio::time::timeout(budget, task).await {
        Ok(Ok(r)) => Some(r),
        Ok(Err(e)) => Some(Err(e.to_string())),
        Err(_) => None,
    }
}

fn say(e: String) -> String {
    let mut c = e.chars();
    let first: String = c.next().map(|f| f.to_uppercase().collect()).unwrap_or_default();
    format!("{first}{}.", c.as_str().trim_end_matches('.'))
}

fn pending(action: &Action) -> &'static str {
    if *action == Action::PowerOn { "Включаю телевизор." } else { "Выполняю на телевизоре." }
}

struct LgTv(Arc<Core>);

impl LgTv {
    fn parse(&self, text: &str) -> Option<Action> {
        let cfg = self.0.config();
        let known = |n: &str| apps::known(n) || cfg.aliases.iter().any(|(p, _)| parse::norm(p) == n);
        parse::parse(text, cfg.opts, &known)
    }

    async fn panel(&self, id: &str) -> Result<String, String> {
        let core = &self.0;
        match id {
            "find" => {
                let found = net::discover().await?;
                let Some(first) = found.first() else {
                    return Ok("Телевизор не найден. Включите его и укажите IP вручную (на телевизоре: Настройки → Сеть).".into());
                };
                if found.len() == 1 {
                    let mut s = core.saved.write().unwrap();
                    s.ip = first.to_string();
                    store(&s);
                }
                let list = found.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
                Ok(if found.len() == 1 { format!("Найден телевизор {list}. Теперь нажмите «Подключить».") }
                   else { format!("Найдено несколько: {list}. Впишите нужный IP в настройки.") })
            }
            "connect" => {
                core.ip()?;
                let c = core.clone();
                let task = tokio::spawn(async move {
                    let r = c.pair().await;
                    if let Err(e) = &r { eprintln!("lg-tv: сопряжение: {e}"); }
                    r
                });
                match tokio::time::timeout(Duration::from_secs(17), task).await {
                    Ok(Ok(Ok(()))) => Ok("Телевизор подключён.".into()),
                    Ok(Ok(Err(e))) => Err(say(e)),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Ok("Подтвердите подключение на экране телевизора, затем нажмите «Проверить».".into()),
                }
            }
            "check" => match within(core, Action::StatusAll, Duration::from_secs(12)).await {
                Some(Ok(Some(s))) => Ok(if core.macs().is_empty() { format!("{s} MAC-адрес неизвестен: включение голосом не сработает.") } else { s }),
                Some(Err(e)) => Err(say(e)),
                _ => Ok("Ещё жду телевизор, повторите через несколько секунд.".into()),
            },
            "apps" => {
                let mut slot = core.conn.try_lock().map_err(|_| "Телевизор занят, повторите.".to_string())?;
                let tv = core.link(&mut slot).await.map_err(say)?;
                let names = Core::apps(tv).await.map_err(say)?.into_iter().map(|a| a.1).collect::<Vec<_>>().join(", ");
                Ok(names.chars().take(490).collect())
            }
            _ => Err("Неизвестная кнопка".into()),
        }
    }
}

const ACTIONS: &[&str] = &["power_on", "power_off", "screen_on", "screen_off", "volume_up", "volume_down", "set_volume", "mute",
    "unmute", "open_app", "close_app", "list_apps", "play", "pause", "stop", "forward", "rewind", "seek_seconds", "input",
    "button", "channel_up", "channel_down", "channel", "type_text", "status"];
const BUTTONS: &[&str] = &["UP", "DOWN", "LEFT", "RIGHT", "ENTER", "BACK", "EXIT", "HOME", "MENU", "INFO", "GUIDE"];

fn from_tool(args: &Value, step: i64) -> Result<Action, String> {
    let value = match &args["value"] { Value::String(s) => s.trim().to_string(), Value::Number(n) => n.to_string(), _ => String::new() };
    let num = || value.parse::<i64>().map_err(|_| "нужно число в value".to_string());
    let text = || (!value.is_empty()).then(|| value.clone()).ok_or_else(|| "нужно value".to_string());
    use Action::*;
    Ok(match args["action"].as_str().unwrap_or("") {
        "power_on" => PowerOn, "power_off" => PowerOff, "screen_on" => ScreenOn, "screen_off" => ScreenOff,
        "volume_up" => Volume(num().unwrap_or(step).clamp(1, 50)),
        "volume_down" => Volume(-num().unwrap_or(step).clamp(1, 50)),
        "set_volume" => VolumeSet(num()?.clamp(0, 100) as u8),
        "mute" => Mute(true), "unmute" => Mute(false),
        "open_app" => OpenApp(text()?), "close_app" => CloseApp,
        "play" => Media(self::Media::Play), "pause" => Media(self::Media::Pause), "stop" => Media(self::Media::Stop),
        "forward" => Media(self::Media::Forward), "rewind" => Media(self::Media::Rewind),
        "seek_seconds" => Seek(num()?.clamp(-600, 600)),
        "input" => {
            let n: String = value.chars().filter(char::is_ascii_digit).collect();
            Input(match n.parse::<u8>() { Ok(n @ 1..=4) => format!("HDMI_{n}"), _ => return Err("value: номер HDMI от 1 до 4".into()) })
        }
        "button" => {
            let v = value.to_uppercase();
            Button(BUTTONS.iter().find(|b| **b == v).ok_or_else(|| format!("value: одна из кнопок {}", BUTTONS.join(", ")))?, 1)
        }
        "channel_up" => ChannelStep(1), "channel_down" => ChannelStep(-1),
        "channel" => Channel(num()?.clamp(1, 999) as u16),
        "type_text" => Text(text()?.chars().take(200).collect()),
        "status" => StatusAll,
        _ => return Err("неизвестное действие".into()),
    })
}

impl Plugin for LgTv {
    fn tools(&self) -> Vec<Value> {
        vec![json!({
            "type": "function",
            "name": "lg_tv",
            "description": "Управление телевизором LG в доме: питание, громкость, приложения (YouTube, Netflix и другие), пауза и перемотка, входы HDMI, кнопки пульта, каналы, ввод текста, состояние. Используй, когда речь о телевизоре. Не для колонки и умного дома.",
            "parameters": {"type": "object", "properties": {
                "action": {"type": "string", "enum": ACTIONS},
                "value": {"type": "string", "description": "open_app: название приложения; set_volume: 0-100; volume_up/down: шаг; seek_seconds: секунды, назад со знаком минус; input: номер HDMI; button: UP, DOWN, LEFT, RIGHT, ENTER, BACK, EXIT, HOME, MENU, INFO, GUIDE; channel: номер; type_text: текст в открытое поле ввода"}
            }, "required": ["action"]}
        })]
    }

    fn configure(&self, settings: Map<String, Value>) {
        let new = config(&settings);
        if new.ip != self.0.config().ip && let Ok(mut c) = self.0.conn.try_lock() { *c = None; }
        *self.0.config.write().unwrap() = new;
    }

    fn request(&self, method: &str, params: Value) -> Response<'_> {
        let method = method.to_owned();
        // Порядок событий важен, поэтому ставим их в очередь сразу, а не в параллельной задаче.
        if method == "event" && let Some(event) = duck::Event::parse(params["type"].as_str().unwrap_or("")) {
            let _ = self.0.events.send(event);
        }
        Box::pin(async move {
            match method.as_str() {
                "command" => {
                    let Some(action) = self.parse(params.as_str().unwrap_or("")) else { return Ok(Value::Null) };
                    let wait = pending(&action);
                    Ok(match within(&self.0, action, Duration::from_millis(1500)).await {
                        Some(Ok(Some(s))) => json!(s),
                        // нет такого приложения: пусть разберётся нейросеть
                        Some(Ok(None)) => json!({"passthrough": true}),
                        Some(Err(e)) => json!(say(e)),
                        None => json!(wait),
                    })
                }
                "voice.command" => {
                    let Some(action) = self.parse(params["text"].as_str().unwrap_or("")) else {
                        return Ok(json!({"status": "declined"}));
                    };
                    let wait = pending(&action);
                    Ok(match within(&self.0, action, Duration::from_secs(12)).await {
                        Some(Ok(Some(s))) => json!({"status": "handled", "answer": s}),
                        Some(Ok(None)) => json!({"status": "declined"}),
                        Some(Err(e)) => json!({"status": "failed", "answer": say(e)}),
                        None => json!({"status": "handled", "answer": wait}),
                    })
                }
                "tool" => {
                    if params["name"] != "lg_tv" { return Err("неизвестный инструмент".into()); }
                    let args = &params["arguments"];
                    if args["action"] == "list_apps" {
                        return self.panel("apps").await.map(|s| json!(s));
                    }
                    let action = from_tool(args, self.0.config().opts.step)?;
                    let wait = pending(&action);
                    match within(&self.0, action, Duration::from_secs(12)).await {
                        Some(Ok(Some(s))) => Ok(json!(s)),
                        Some(Ok(None)) => Err("Такого приложения на телевизоре нет. Список: list_apps.".into()),
                        Some(Err(e)) => Err(say(e)),
                        None => Ok(json!(wait)),
                    }
                }
                "panel.action" => {
                    let id = params["action"].as_str().unwrap_or("");
                    self.panel(id).await.map(|m| json!({"message": m.chars().take(500).collect::<String>()}))
                }
                _ => Ok(Value::Null),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    process::serve_rpc(|init, _host| {
        let (events, queue) = tokio::sync::mpsc::unbounded_channel();
        let core = Arc::new(Core {
            config: RwLock::new(config(&init.settings)),
            saved: RwLock::new(load()),
            conn: Mutex::new(None),
            events,
        });
        // если процесс перезапустили посреди разговора, вернуть громкость
        if core.saved.read().unwrap().duck.is_some() { let _ = core.events.send(duck::Event::End); }
        tokio::spawn(duck::worker(core.clone(), queue));
        Ok(Box::new(LgTv(core)))
    })
    .await
}

#[cfg(test)]
mod tests;
