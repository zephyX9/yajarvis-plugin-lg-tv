//! Разбор русских фраз. Чистые функции: всё непонятное отдаётся дальше (None).

#[derive(Clone, Debug, PartialEq)]
pub enum Media { Play, Pause, Stop, Forward, Rewind }

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    PowerOn, PowerOff, ScreenOn, ScreenOff,
    Volume(i64), VolumeSet(u8), Mute(bool),
    OpenApp(String), CloseApp,
    Media(Media), Seek(i64),
    Input(String),
    Button(&'static str, u8),
    ChannelStep(i8), Channel(u16),
    Text(String),
    StatusPower, StatusVolume, StatusApp, StatusAll,
}

#[derive(Clone, Copy)]
pub struct Opts {
    /// «сделай громче», «пауза» без слова «телевизор»
    pub short: bool,
    /// «открой нетфликс» без слова «телевизор»
    pub apps: bool,
    pub step: i64,
}

pub fn norm(s: &str) -> String {
    let s = s.to_lowercase().replace('ё', "е");
    let c: String = s.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    c.split_whitespace().collect::<Vec<_>>().join(" ")
}

const TV: &[&str] = &["телевизор", "телевизора", "телевизору", "телевизоре", "телевизором", "телек", "телека", "телеку",
    "телеке", "телик", "телика", "телику", "телике", "тв", "tv", "телевизионный"];
const LEAD: &[&str] = &["джарвис", "jarvis", "пожалуйста", "ну", "эй", "а", "слушай", "давай", "мне", "теперь"];
const OPEN: &[&str] = &["включи", "открой", "запусти", "вруби", "поставь", "покажи"];

pub fn number(words: &[&str]) -> Option<i64> {
    if let [w] = words && let Ok(n) = w.parse() { return Some(n); }
    let one = |w: &str| -> Option<i64> {
        let list = ["ноль", "один", "два", "три", "четыре", "пять", "шесть", "семь", "восемь", "девять", "десять",
            "одиннадцать", "двенадцать", "тринадцать", "четырнадцать", "пятнадцать", "шестнадцать", "семнадцать",
            "восемнадцать", "девятнадцать"];
        let w = match w { "одну" | "одна" | "первый" => "один", "две" | "второй" => "два", "третий" => "три",
            "четвертый" => "четыре", _ => w };
        list.iter().position(|x| *x == w).map(|p| p as i64)
    };
    let tens = |w: &str| ["двадцать", "тридцать", "сорок", "пятьдесят", "шестьдесят", "семьдесят", "восемьдесят",
        "девяносто"].iter().position(|x| *x == w).map(|p| (p as i64 + 2) * 10);
    match words {
        [w] if *w == "сто" => Some(100),
        [w] => one(w).or_else(|| tens(w)),
        [a, b] => Some(tens(a)? + one(b).filter(|n| (1..10).contains(n))?),
        _ => None,
    }
}

/// «hdmi 1», «эйч ди эм ай два», «хдми» → HDMI_1
fn hdmi(words: &[&str]) -> Option<String> {
    let joined = words.join(" ");
    for name in ["hdmi", "эйч ди эм ай", "эйчдиэмай", "эйч ди ми ай", "хдми", "аш дэ эм и", "эш ди эм ай"] {
        if let Some(rest) = joined.strip_prefix(name) {
            let rest: Vec<&str> = rest.split_whitespace().collect();
            let n = if rest.is_empty() { 1 } else { number(&rest)? };
            return (1..=4).contains(&n).then(|| format!("HDMI_{n}"));
        }
        // слитно: hdmi1
        if words.len() == 1 && words[0].len() == name.len() + 1 && words[0].starts_with(name) {
            let n: u8 = words[0][name.len()..].parse().ok()?;
            return (1..=4).contains(&n).then(|| format!("HDMI_{n}"));
        }
    }
    None
}

fn seconds(words: &[&str]) -> Option<i64> {
    if words.is_empty() { return None; }
    if words == ["минуту"] { return Some(60); }
    if words == ["полминуты"] { return Some(30); }
    let (unit, n) = words.split_last()?;
    let mul = if unit.starts_with("сек") { 1 } else if unit.starts_with("мин") { 60 } else { return None };
    Some(number(n)? * mul)
}

/// (фраза без слова «телевизор», было ли оно, было ли «на телевизоре»)
fn strip_tv(text: &str) -> (Vec<String>, bool, bool) {
    let n = norm(text);
    let mut words: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
    while words.first().is_some_and(|w| LEAD.contains(w)) { words.remove(0); }
    while words.last() == Some(&"пожалуйста") { words.pop(); }
    let mut out: Vec<String> = Vec::new();
    let mut tv = false;
    let mut on_tv = false;
    for w in words {
        if TV.contains(&w) {
            tv = true;
            if matches!(out.last().map(String::as_str), Some("на" | "у" | "в")) { out.pop(); on_tv = true; }
        } else {
            out.push(w.into());
        }
    }
    (out, tv, on_tv)
}

pub fn parse(text: &str, o: Opts, known_app: &dyn Fn(&str) -> bool) -> Option<Action> {
    use Action::*;
    let (owned, tv, on_tv) = strip_tv(text);
    let w: Vec<&str> = owned.iter().map(String::as_str).collect();
    let r = w.join(" ");
    let r = r.as_str();
    let near = tv || o.short;

    // входы однозначны сами по себе
    if let Some((first, rest)) = w.split_first()
        && (OPEN.contains(first) || matches!(*first, "переключи" | "переключись" | "перейди"))
    {
        let rest: Vec<&str> = rest.iter().copied().skip_while(|x| matches!(*x, "на" | "вход" | "в")).collect();
        if let Some(id) = hdmi(&rest) { return Some(Input(id)); }
    }

    if tv {
        match r {
            "включи" | "включить" | "вруби" | "включай" | "разбуди" => return Some(PowerOn),
            "выключи" | "выключить" | "отключи" | "выруби" | "выключай" => return Some(PowerOff),
            "включен" | "включен ли" | "работает" | "работает ли" | "выключен ли" | "статус" => return Some(if r == "статус" { StatusAll } else { StatusPower }),
            "выключи экран" | "погаси экран" => return Some(ScreenOff),
            "включи экран" => return Some(ScreenOn),
            "что" | "что сейчас" | "что идет" | "что открыто" | "что сейчас открыто" | "что запущено" | "что включено" => return Some(StatusApp),
            _ => {}
        }
    }

    if near {
        let loud = |x: &str| matches!(x, "громче" | "погромче");
        let quiet = |x: &str| matches!(x, "тише" | "потише");
        // «сделай громче на 5», «прибавь звук», «убавь на три»
        let mut rest: Vec<&str> = w.clone();
        let mut dir = 0;
        if rest.first().is_some_and(|x| matches!(*x, "сделай" | "сделать")) { rest.remove(0); }
        if rest.first() == Some(&"звук") { rest.remove(0); }
        match rest.first().copied() {
            Some(x) if loud(x) || matches!(x, "прибавь" | "увеличь" | "добавь") => dir = 1,
            Some(x) if quiet(x) || matches!(x, "убавь" | "уменьши") => dir = -1,
            _ => {}
        }
        if dir != 0 {
            rest.remove(0);
            while rest.first().is_some_and(|x| matches!(*x, "звук" | "громкость" | "немного" | "чуть" | "на")) { rest.remove(0); }
            if rest.is_empty() { return Some(Volume(dir * o.step)); }
            if let Some(n) = number(&rest) && (1..=50).contains(&n) { return Some(Volume(dir * n)); }
            return None;
        }
        let vol: &[&str] = match w.as_slice() {
            ["громкость", "на", n @ ..] | ["поставь" | "установи" | "сделай", "громкость", "на", n @ ..]
            | ["поставь" | "установи" | "сделай", "громкость", n @ ..] | ["громкость", n @ ..] => n,
            _ => &[],
        };
        if let Some(n) = number(vol) && (0..=100).contains(&n) { return Some(VolumeSet(n as u8)); }
        match r {
            "выключи звук" | "отключи звук" | "без звука" | "убери звук" => return Some(Mute(true)),
            "включи звук" | "верни звук" => return Some(Mute(false)),
            "какая громкость" | "какая сейчас громкость" | "громкость" => return Some(StatusVolume),
            "что открыто" | "какое приложение открыто" => return Some(StatusApp),
            "пауза" | "поставь на паузу" | "на паузу" | "останови" => return Some(Media(self::Media::Pause)),
            "продолжи" | "продолжить" | "играй" | "воспроизведи" | "сними с паузы" | "плей" => return Some(Media(self::Media::Play)),
            "стоп" | "останови воспроизведение" if tv => return Some(Media(self::Media::Stop)),
            "домой" | "на главную" | "главный экран" | "открой главный экран" => return Some(Button("HOME", 1)),
            "назад" | "вернись назад" => return Some(Button("BACK", 1)),
            "ок" | "окей" | "выбери" | "нажми ок" | "подтверди" => return Some(Button("ENTER", 1)),
            "выйди" | "выход" => return Some(Button("EXIT", 1)),
            "следующий канал" | "канал вперед" => return Some(ChannelStep(1)),
            "предыдущий канал" | "канал назад" => return Some(ChannelStep(-1)),
            "закрой приложение" | "закрой" => return Some(CloseApp),
            _ => {}
        }
        // «перемотай вперед на 30 секунд»
        if let Some((first, rest)) = w.split_first() && matches!(*first, "перемотай" | "перемотать" | "мотни" | "отмотай") {
            let mut rest = rest.to_vec();
            let mut dir = if *first == "отмотай" { -1 } else { 1 };
            if let Some(d) = rest.first() && matches!(*d, "вперед" | "назад") {
                dir = if *d == "назад" { -1 } else { 1 };
                rest.remove(0);
            }
            if rest.first() == Some(&"на") { rest.remove(0); }
            if rest.is_empty() { return Some(Media(if dir > 0 { self::Media::Forward } else { self::Media::Rewind })); }
            return seconds(&rest).filter(|s| (1..=600).contains(s)).map(|s| Seek(dir * s));
        }
        // стрелки: «вниз», «вправо на три»
        let arrows = match w.as_slice() { ["нажми" | "листай" | "стрелка" | "стрелку", a @ ..] => a, a => a };
        if let Some((d, n)) = arrows.split_first() {
            let key = match *d { "вверх" => Some("UP"), "вниз" => Some("DOWN"), "влево" => Some("LEFT"), "вправо" => Some("RIGHT"), _ => None };
            if let Some(key) = key {
                let n = if n.is_empty() { Some(1) } else { number(n.strip_prefix(["на"].as_slice()).unwrap_or(n)) };
                return n.filter(|n| (1..=20).contains(n)).map(|n| Button(key, n as u8));
            }
        }
        match w.as_slice() {
            ["канал", n @ ..] | ["включи" | "переключи" | "поставь", "канал", n @ ..] | ["переключи", "на", "канал", n @ ..] => {
                if let Some(n) = number(n) && (1..=999).contains(&n) { return Some(Channel(n as u16)); }
            }
            ["напиши" | "введи" | "напечатай", t @ ..] if tv && !t.is_empty() => return Some(Text(t.join(" "))),
            _ => {}
        }
    }

    // приложения
    if let Some((verb, rest)) = w.split_first() && OPEN.contains(verb) {
        let rest: Vec<&str> = rest.iter().copied().skip_while(|x| matches!(*x, "приложение" | "программу")).collect();
        let name = rest.join(" ");
        if name.is_empty() || rest.len() > 3 { return None; }
        // незнакомое название берём только из «… на телевизоре»
        if (on_tv && !matches!(*verb, "поставь" | "покажи") && !rest.contains(&"и")) || ((tv || o.apps) && known_app(&name)) {
            return Some(OpenApp(name));
        }
    }
    None
}
