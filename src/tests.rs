use super::*;

fn p(text: &str) -> Option<Action> {
    parse::parse(text, Opts { short: false, apps: true, step: 3 }, &apps::known)
}

#[test]
fn phrases() {
    use Action::*;
    let cases = [
        ("включи телевизор", PowerOn), ("Джарвис, выключи телек, пожалуйста", PowerOff),
        ("включи ютуб", OpenApp("ютуб".into())), ("открой youtube на телевизоре", OpenApp("youtube".into())),
        ("открой нетфликс", OpenApp("нетфликс".into())), ("включи на телевизоре кинопоиск", OpenApp("кинопоиск".into())),
        ("сделай громче на телевизоре", Volume(3)), ("убавь телевизор на пять", Volume(-5)),
        ("сделай телевизор потише", Volume(-3)), ("громкость телевизора двадцать пять", VolumeSet(25)),
        ("поставь громкость на телевизоре 10", VolumeSet(10)), ("выключи звук на телевизоре", Mute(true)),
        ("включи звук на телике", Mute(false)), ("пауза на телевизоре", Media(parse::Media::Pause)),
        ("продолжи на телевизоре", Media(parse::Media::Play)), ("перемотай на телевизоре назад на 30 секунд", Seek(-30)),
        ("перемотай телевизор вперед", Media(parse::Media::Forward)), ("переключи на hdmi 1", Input("HDMI_1".into())),
        ("переключи телевизор на эйч ди эм ай два", Input("HDMI_2".into())), ("включи hdmi1 на телевизоре", Input("HDMI_1".into())),
        ("какая громкость на телевизоре", StatusVolume), ("что открыто на телевизоре", StatusApp),
        ("включен ли телевизор", StatusPower), ("на телевизоре вниз на три", Button("DOWN", 3)),
        ("телевизор домой", Button("HOME", 1)), ("включи канал пять на телевизоре", Channel(5)),
    ];
    for (text, want) in cases {
        assert_eq!(p(text), Some(want), "{text}");
    }
}

/// Команды колонки и умного дома не перехватываем.
#[test]
fn foreign_phrases() {
    for text in ["включи свет", "выключи музыку", "сделай громче", "убавь", "пауза", "включи музыку",
        "включи ютуб котиков", "расскажи про телевизоры", "сколько стоит хороший телевизор", "открой шторы",
        "выключи будильник", "какая погода", "включи радио", "назад", "громкость 5", "поставь таймер на 5 минут", "",
        "телевизор", "включи свет и телевизор"] {
        assert_eq!(p(text), None, "{text}");
    }
}

#[test]
fn short_mode() {
    let o = Opts { short: true, apps: true, step: 2 };
    assert_eq!(parse::parse("сделай громче", o, &apps::known), Some(Action::Volume(2)));
    assert_eq!(parse::parse("убавь", o, &apps::known), Some(Action::Volume(-2)));
    assert_eq!(parse::parse("включи свет", o, &apps::known), None);
}

#[test]
fn app_search() {
    let list: Vec<(String, String)> = [("youtube.leanback.v4", "YouTube"), ("netflix", "Netflix"), ("com.x.kp", "Кинопоиск"),
        ("com.x.smart", "SmartTube")].map(|(a, b)| (a.to_string(), b.to_string())).to_vec();
    let id = |n: &str| apps::find(n, &list, &[("видосики".into(), "SmartTube".into())]).map(|a| a.0.as_str());
    assert_eq!(id("ютуб"), Some("youtube.leanback.v4"));
    assert_eq!(id("нетфликс"), Some("netflix"));
    assert_eq!(id("кинопоиск"), Some("com.x.kp"));
    assert_eq!(id("видосики"), Some("com.x.smart"));
    assert_eq!(id("окко"), None);
    assert_eq!(id("фильм"), None);
}

#[test]
fn guards() {
    assert!(net::local("192.168.1.5".parse().unwrap()));
    assert!(!net::local("8.8.8.8".parse().unwrap()));
    assert!(net::parse_mac("AA:bb:cc:dd:ee:0f").is_some());
    assert!(net::parse_mac("aabbccddeeff").is_none());
    assert!(from_tool(&json!({"action":"input","value":"7"}), 3).is_err());
    assert_eq!(from_tool(&json!({"action":"set_volume","value":"500"}), 3), Ok(Action::VolumeSet(100)));
}
