//! Поиск приложения на телевизоре по произнесённому названию.
use crate::parse::norm;

/// (как говорят, известные id webOS, часть названия)
const KNOWN: &[(&[&str], &[&str], &str)] = &[
    (&["ютуб", "ютьюб", "youtube", "you tube", "ютюб"], &["youtube.leanback.v4"], "youtube"),
    (&["нетфликс", "нетфлекс", "netflix"], &["netflix"], "netflix"),
    (&["кинопоиск", "kinopoisk"], &[], "кинопоиск"),
    (&["окко", "okko"], &[], "okko"),
    (&["иви", "ivi"], &[], "ivi"),
    (&["винк", "wink"], &[], "wink"),
    (&["кион", "kion"], &[], "kion"),
    (&["рутуб", "rutube"], &[], "rutube"),
    (&["вк видео", "vk видео", "vk video"], &[], "vk видео"),
    (&["смотрешка"], &[], "смотрешка"),
    (&["твич", "twitch"], &["twitch"], "twitch"),
    (&["спотифай", "spotify"], &["spotify-beehive"], "spotify"),
    (&["амазон", "прайм", "прайм видео", "prime video"], &["amazon"], "prime video"),
    (&["эпл тв", "apple tv", "эппл тв"], &["com.apple.appletv"], "apple tv"),
    (&["диснеи", "дисней", "disney"], &["com.disney.disneyplus-prod"], "disney"),
    (&["плекс", "plex"], &["cdp-30"], "plex"),
    (&["браузер", "интернет"], &["com.webos.app.browser"], "browser"),
    (&["настройки"], &["com.palm.app.settings"], "настройки"),
    (&["прямой эфир", "телеканалы", "эфир"], &["com.webos.app.livetv"], "live tv"),
    (&["магазин приложений", "магазин"], &["com.webos.app.discovery"], "lg content store"),
];

pub fn known(name: &str) -> bool {
    KNOWN.iter().any(|(said, _, _)| said.contains(&name))
}

fn translit(s: &str) -> String {
    let mut out = String::new();
    for c in norm(s).chars() {
        out.push_str(match c {
            'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d", 'е' | 'э' => "e", 'ж' => "zh", 'з' => "z",
            'и' | 'й' | 'ы' => "i", 'к' => "k", 'л' => "l", 'м' => "m", 'н' => "n", 'о' => "o", 'п' => "p", 'р' => "r",
            'с' => "s", 'т' => "t", 'у' => "u", 'ф' => "f", 'х' => "h", 'ц' => "ts", 'ч' => "ch", 'ш' | 'щ' => "sh",
            'ю' => "yu", 'я' => "ya", 'ъ' | 'ь' | ' ' => "",
            _ => { out.push(c); continue }
        });
    }
    out
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (prev + usize::from(x != *y)).min(row[j] + 1).min(row[j + 1] + 1);
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// apps: (id, title); aliases: (фраза, название или id приложения)
pub fn find<'a>(name: &str, apps: &'a [(String, String)], aliases: &[(String, String)]) -> Option<&'a (String, String)> {
    let name = norm(name);
    if name.is_empty() { return None; }
    if let Some((_, target)) = aliases.iter().find(|(p, _)| norm(p) == name) {
        return apps.iter().find(|(id, t)| id == target || norm(t) == norm(target));
    }
    if let Some(hit) = apps.iter().find(|(id, t)| norm(t) == name || *id == name) { return Some(hit); }
    if let Some((_, ids, part)) = KNOWN.iter().find(|(said, _, _)| said.contains(&name.as_str())) {
        return apps.iter().find(|(id, _)| ids.contains(&id.as_str()))
            .or_else(|| apps.iter().find(|(id, t)| norm(t).contains(part) || id.contains(&part.replace(' ', ""))));
    }
    let q = translit(&name);
    apps.iter()
        .map(|app| (distance(&q, &translit(&app.1)), app))
        .filter(|(d, _)| *d <= q.chars().count() / 5)
        .min_by_key(|(d, _)| *d)
        .map(|(_, app)| app)
}
