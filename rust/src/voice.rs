//! A single final-text listener, following hackalice's Spotify recipe.
use crate::{
    player::{Job, Shared},
    wire,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
pub(crate) fn clean(text: &str) -> String {
    let text = text
        .to_lowercase()
        .replace('ё', "е")
        .replace([',', ';'], " ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = text.as_str();
    if let Some(rest) = text.strip_prefix("алиса ") {
        text = rest;
    }
    text = text.trim();
    if let Some(rest) = text.strip_suffix(" пожалуйста") {
        text = rest.trim();
    }
    text.trim_matches(|c: char| c.is_whitespace() || ".!?:".contains(c))
        .to_string()
}
/// Drop the filler words people put between "включи" and the actual request:
/// "включи мне пожалуйста песню X" must search for "X", not for the whole tail.
fn strip_fillers(query: &str) -> &str {
    const FILLERS: [&str; 22] = [
        "мне ",
        "нам ",
        "всем ",
        "для нас ",
        "пожалуйста ",
        "плиз ",
        "пж ",
        "какую-нибудь ",
        "какую нибудь ",
        "какой-нибудь ",
        "какой нибудь ",
        "что-нибудь ",
        "что нибудь ",
        "чего-нибудь ",
        "чего нибудь ",
        "что-то ",
        "что то ",
        "немного ",
        "немножко ",
        "чуть-чуть ",
        "чуть чуть ",
        "просто ",
    ];
    let mut current = query;
    loop {
        let trimmed = current.trim_start();
        match FILLERS.iter().find_map(|f| trimmed.strip_prefix(f)) {
            Some(rest) => current = rest,
            None => return trimmed,
        }
    }
}
/// While a phone owns the speaker the mod stays out of the way, except for an
/// explicit Apple Music request or "продолжай" with a queued track: those take
/// the output back and end the phone's AirPlay session.
///
/// In "apple" mode every music command belongs to the plugin — the station's own
/// music is not allowed to answer at all.
pub fn takeover(action: &str, has_queue: bool, mode: &str) -> bool {
    if action == "mode" || action == "shuffle" || mode == "apple" {
        return true;
    }
    match action {
        "resume" => has_queue,
        "play" | "auto" | "artist" | "album" | "playlist" | "library" | "favorites" | "similar"
        | "radio" | "charts" | "genre" | "for_you" | "recent" | "library_playlists"
        | "library_playlist" | "library_albums" | "library_artists" | "artist_albums"
        | "lyrics" | "smart" => true,
        _ => false,
    }
}
/// Voice switch between the two music sources.
pub fn mode_command(text: &str) -> Option<&'static str> {
    const APPLE: [&str; 19] = [
        "слушаем apple music",
        "слушаем эпл мьюзик",
        "включаем apple music",
        "включаем эпл мьюзик",
        "включи apple music",
        "включи эпл мьюзик",
        "включи эпл мюзик",
        "режим apple music",
        "режим эпл мьюзик",
        "только apple music",
        "только эпл мьюзик",
        "слушай apple music",
        "слушай эпл мьюзик",
        "переключись на apple music",
        "переключись на эпл мьюзик",
        "переключись на эпл мюзик",
        "переключи на apple music",
        "переключи на эпл мьюзик",
        "переключи на эпл мюзик",
    ];
    const NATIVE: [&str; 10] = [
        "слушаем яндекс музыку",
        "включаем яндекс музыку",
        "включай яндекс музыку",
        "включи яндекс музыку",
        "режим яндекс музыка",
        "режим яндекс музыку",
        "слушай яндекс музыку",
        "верни яндекс музыку",
        "переключись на яндекс музыку",
        "переключи на яндекс музыку",
    ];
    if APPLE.contains(&text) {
        return Some("apple");
    }
    if NATIVE.contains(&text) {
        return Some("native");
    }
    None
}
/// Random order of playlists: on and off phrases.
pub fn shuffle_command(text: &str) -> Option<&'static str> {
    const ON: [&str; 16] = [
        "включи случайный порядок",
        "случайный порядок",
        "перемешай",
        "перемешай песни",
        "перемешай очередь",
        "включи перемешивание",
        "включи случайное воспроизведение",
        "включи шаффл",
        "случайно",
        "в случайном порядке",
        "включи в случайном порядке",
        "играй в случайном порядке",
        "поставь на шаффл",
        "на шаффл",
        "шаффл",
        "вперемешку",
    ];
    const OFF: [&str; 12] = [
        "выключи случайный порядок",
        "отключи случайный порядок",
        "выключи перемешивание",
        "играй по порядку",
        "по порядку",
        "без случайного порядка",
        "выключи шаффл",
        "подряд",
        "играй подряд",
        "в обычном порядке",
        "без шаффла",
        "без перемешивания",
    ];
    if ON.contains(&text) {
        return Some("on");
    }
    if OFF.contains(&text) {
        return Some("off");
    }
    None
}
/// "Find the song that goes …": Apple's catalog search indexes lyrics, so the
/// remembered line can be passed straight to the songs search.
pub fn lyrics_command(text: &str) -> Option<&str> {
    const MARKERS: [&str; 39] = [
        "найди песню по словам ",
        "найди песню по тексту ",
        "найди песню по строчке ",
        "найди песню со словами ",
        "найди трек по словам ",
        "найди трек по тексту ",
        "включи песню по словам ",
        "включи песню по тексту ",
        "включи песню по строчке ",
        "включи песню со словами ",
        "включи трек по словам ",
        "включи трек по тексту ",
        "включи трек со словами ",
        "подбери песню по словам ",
        "подбери песню по тексту ",
        "подбери по словам ",
        "включи песню где поется ",
        "включи песню где поётся ",
        "найди песню где поется ",
        "найди песню где поётся ",
        "что за песня где поется ",
        "что за песня где поётся ",
        "что за песня со словами ",
        "что за песня по словам ",
        "песня где поется ",
        "песня где поётся ",
        "песня со словами ",
        "песня по словам ",
        "песня по тексту ",
        "слова из песни ",
        "строчка из песни ",
        "по словам песни ",
        "по тексту песни ",
        "по строчке из песни ",
        "найди по словам ",
        "найди по тексту ",
        "включи по словам ",
        "включи по тексту ",
        "подбери по тексту ",
    ];
    for marker in MARKERS {
        if let Some(rest) = text.strip_prefix(marker) {
            let query = strip_fillers(rest)
                .trim()
                .trim_matches(|c: char| c.is_whitespace() || "\"'«»".contains(c))
                .trim();
            if let Some(rest) = query.strip_suffix(" пожалуйста") {
                return (rest.trim().chars().count() >= 3).then_some(rest.trim());
            }
            return (query.chars().count() >= 3).then_some(query);
        }
    }
    None
}

/// A plain "find …" request: the service decides whether the phrase is a title
/// or a line from the lyrics.
pub fn smart_command(text: &str) -> Option<&str> {
    const MARKERS: [&str; 11] = [
        "что это за песня ",
        "что это за трек ",
        "что за композиция ",
        "какая это песня ",
        "какой это трек ",
        "что за песня ",
        "что за трек ",
        "какая песня ",
        "найти ",
        "поищи ",
        "найди ",
    ];
    for marker in MARKERS {
        if let Some(rest) = text.strip_prefix(marker) {
            let mut query = strip_fillers(rest).trim();
            for prefix in [
                "песню под названием ",
                "трек под названием ",
                "песню ",
                "трек ",
                "композицию ",
                "музыку ",
            ] {
                if let Some(value) = query.strip_prefix(prefix) {
                    query = value.trim();
                    break;
                }
            }
            query = query.trim_matches(|c: char| c.is_whitespace() || "\"'«»".contains(c));
            return (query.chars().count() >= 2).then_some(query);
        }
    }
    None
}

/// "Play my liked songs": the Apple playlist is called «Любимые треки», but
/// people call it избранное, понравившиеся, лайки and so on, with any verb.
pub fn favorites_command(text: &str) -> bool {
    const NOUNS: [&str; 57] = [
        "любимые треки",
        "любимые песни",
        "любимые композиции",
        "любимая музыка",
        "любимую музыку",
        "любимое",
        "мои любимые",
        "мои любимые треки",
        "мои любимые песни",
        "мою любимую музыку",
        "все любимые треки",
        "все мои любимые",
        "понравившиеся",
        "понравившиеся песни",
        "понравившиеся треки",
        "понравившееся",
        "избранное",
        "избранные",
        "избранные песни",
        "избранные треки",
        "мое избранное",
        "моё избранное",
        "лайки",
        "мои лайки",
        "лайкнутые",
        "лайкнутые песни",
        "лайкнутые треки",
        "треки с лайками",
        "песни с лайками",
        "музыку которую я лайкал",
        "песни которые я лайкал",
        "треки которые мне нравятся",
        "любимые",
        "любимого",
        "любимый трек",
        "сердечки",
        "мои сердечки",
        "треки в сердечке",
        "в сердечке",
        "закладки",
        "мои закладки",
        "сохраненные треки",
        "сохраненное",
        "музыку которая мне нравится",
        "песни которые мне нравятся",
        "все что мне нравится",
        "что мне нравится",
        "лайкнутое",
        "лайкнутые композиции",
        "мое любимое",
        "мою любимую",
        "любимую",
        "самые любимые",
        "все любимые",
        "то что я лайкал",
        "все что я лайкал",
        "что я лайкал",
    ];
    const VERBS: [&str; 25] = [
        "включи ",
        "включи-ка ",
        "поставь ",
        "вруби ",
        "запусти ",
        "играй ",
        "сыграй ",
        "давай ",
        "хочу послушать ",
        "хочу услышать ",
        "хочу послушать песню ",
        "переключи на ",
        "включай ",
        "включайте ",
        "включите ",
        "включить ",
        "поставьте ",
        "поставь-ка ",
        "врубай ",
        "запускай ",
        "слушай ",
        "послушаем ",
        "давай послушаем ",
        "давай включи ",
        "давай врубим ",
    ];
    let text = text.trim();
    if NOUNS.contains(&text) {
        return true;
    }
    VERBS
        .iter()
        .filter_map(|verb| text.strip_prefix(verb))
        .any(|rest| NOUNS.contains(&rest.trim()))
}
/// Strip "музыку"/"песни" around a genre word and resolve it to an Apple
/// Music genre. "включи рок", "рок-музыку" and "музыку в стиле джаз" all work.
fn genre_word(query: &str) -> Option<(&'static str, &'static str, &'static str)> {
    // "классическую музыку" is an alias as a whole; check before stripping.
    if let Some(alias) = crate::apple::genre_alias(&crate::apple::normalize(query)) {
        return Some(alias);
    }
    let mut query = crate::apple::normalize(query);
    loop {
        let mut changed = false;
        for prefix in [
            "музыку ",
            "музыка ",
            "музыки ",
            "жанр ",
            "жанра ",
            "жанре ",
            "в жанре ",
            "в стиле ",
            "стиль ",
            "стиле ",
            "направление ",
            "направления ",
            "что-нибудь ",
            "что нибудь ",
            "чего-нибудь ",
            "чего нибудь ",
            "что-то ",
            "что то ",
            "из ",
            "из жанра ",
            "по ",
            "про ",
            "типа ",
            "наподобие ",
        ] {
            if let Some(rest) = query.strip_prefix(prefix) {
                query = rest.trim().to_string();
                changed = true;
            }
        }
        for suffix in [
            " музыку",
            " музыка",
            " музыки",
            " песни",
            " песня",
            " треки",
            " трек",
            " композиции",
            " композиция",
            " жанра",
            " направления",
        ] {
            if let Some(rest) = query.strip_suffix(suffix) {
                query = rest.trim().to_string();
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    crate::apple::genre_alias(&query)
}
/// Split off the first word so the rest can be matched without allocations.
fn split_first(text: &str) -> (&str, &str) {
    let text = text.trim();
    match text.split_once(char::is_whitespace) {
        Some((first, rest)) => (first, rest.trim_start()),
        None => (text, ""),
    }
}
/// Compare the first word against stems, ignoring hyphens: "хит-парад" is
/// still a chart, "плей-лист" is still a playlist.
fn word_starts(word: &str, stems: &[&str]) -> bool {
    let flat: String = word
        .chars()
        .filter(|c| *c != '-' && *c != '—')
        .flat_map(char::to_lowercase)
        .collect();
    stems.iter().any(|stem| flat.starts_with(stem))
}
fn first_starts(text: &str, stems: &[&str]) -> bool {
    let (first, _) = split_first(text);
    word_starts(first, stems)
}
/// Charts are words like "топ", not every word that begins with "топ"
/// ("топор" is a song).
fn chart_word(word: &str) -> bool {
    let flat: String = word
        .chars()
        .filter(|c| *c != '-' && *c != '—')
        .flat_map(char::to_lowercase)
        .collect();
    matches!(
        flat.as_str(),
        "чарт"
            | "чарты"
            | "чарта"
            | "чарте"
            | "чартов"
            | "хит"
            | "хиты"
            | "хита"
            | "хитов"
            | "хитпарад"
            | "хитпарада"
            | "топ"
            | "топы"
            | "топа"
            | "топе"
            | "топ100"
            | "топ10"
            | "популярное"
            | "популярные"
            | "популярных"
            | "тренд"
            | "тренды"
            | "трендов"
            | "лучшее"
            | "лучшие"
            | "лучших"
    ) || flat.starts_with("популярн")
        || flat.starts_with("тренд")
        || flat.starts_with("лучш")
        || flat.starts_with("хитов")
}
fn charts_command(q: &str) -> Option<(String, String)> {
    let q = q.trim();
    const BARE: [&str; 14] = [
        "что в топе",
        "что сейчас в топе",
        "в тренде",
        "в топ",
        "в топе",
        "в чарте",
        "в чартах",
        "самые популярные",
        "самое популярное",
        "самые лучшие",
        "лучшее",
        "популярное",
        "тренды",
        "топы",
    ];
    if BARE.contains(&q) {
        return Some(("charts".into(), String::new()));
    }
    let (first, rest) = split_first(q);
    let (second, after_second) = split_first(rest);
    let leading_qualifier =
        ["самые", "самое", "самый"].contains(&first) || first.chars().all(|c| c.is_ascii_digit());
    let chart = if leading_qualifier { second } else { first };
    if !chart_word(chart) {
        return None;
    }
    let mut tail = if leading_qualifier {
        after_second
    } else {
        rest
    };
    tail = tail.trim();
    tail = tail
        .strip_prefix("100 ")
        .or_else(|| tail.strip_prefix("10 "))
        .unwrap_or(tail)
        .trim();
    if ["альбомов", "альбомы", "альбома", "пластинок", "пластинки"].contains(&tail)
    {
        return Some(("charts".into(), "albums".into()));
    }
    if [
        "плейлистов",
        "плейлисты",
        "плейлиста",
        "сборников",
        "сборники",
    ]
    .contains(&tail)
    {
        return Some(("charts".into(), "playlists".into()));
    }
    if [
        "песен",
        "песни",
        "треков",
        "треки",
        "исполнителей",
        "артистов",
        "музыки",
    ]
    .contains(&tail)
    {
        return Some(("charts".into(), String::new()));
    }
    if let Some((canonical, _, _)) = genre_word(tail) {
        return Some(("charts".into(), format!("genre:{canonical}")));
    }
    Some(("charts".into(), String::new()))
}
fn radio_command(q: &str) -> Option<(String, String)> {
    let q = q.trim();
    const PERSONAL: [&str; 25] = [
        "радио",
        "радиостанция",
        "станция",
        "станцию",
        "волна",
        "волну",
        "моя станция",
        "мою станцию",
        "моей станции",
        "моя волна",
        "мою волну",
        "моей волны",
        "мое радио",
        "личное радио",
        "личную станцию",
        "персональная станция",
        "персональную станцию",
        "персональное радио",
        "станция для меня",
        "станцию для меня",
        "радио для меня",
        "радио в моем вкусе",
        "станция в моем вкусе",
        "моя персональная станция",
        "мою персональную станцию",
    ];
    if PERSONAL.contains(&q) {
        return Some(("radio".into(), "personal".into()));
    }
    const DISCOVERY: [&str; 12] = [
        "станция открытий",
        "станцию открытий",
        "станции открытий",
        "радио открытий",
        "радио открытия",
        "дискавери",
        "дискавери станция",
        "discovery",
        "discovery station",
        "станция дискавери",
        "станция discovery",
        "поток открытий",
    ];
    if DISCOVERY.contains(&q) {
        return Some(("radio".into(), "discovery".into()));
    }
    const CURRENT_SONG: [&str; 10] = [
        "радио этой песни",
        "радио этого трека",
        "радио текущей песни",
        "радио по этой песне",
        "радио из этой песни",
        "сделай радио из этой песни",
        "радио от этой песни",
        "радио по этому треку",
        "радио из этого трека",
        "радио этой композиции",
    ];
    if CURRENT_SONG.contains(&q) {
        return Some(("radio".into(), "current".into()));
    }
    const CURRENT_ARTIST: [&str; 15] = [
        "похожие исполнители",
        "похожих исполнителей",
        "похожие группы",
        "похожих групп",
        "похожие артисты",
        "похожих артистов",
        "радио похожих исполнителей",
        "радио похожих артистов",
        "радио этого исполнителя",
        "радио этого артиста",
        "радио этой группы",
        "радио похожих",
        "станция похожих",
        "станцию похожих",
        "станция похожих исполнителей",
    ];
    if CURRENT_ARTIST.contains(&q) {
        return Some(("radio".into(), "current_artist".into()));
    }
    for prefix in [
        "радио исполнителя ",
        "радио артиста ",
        "радио артистки ",
        "радио группы ",
        "радио певца ",
        "радио певицы ",
        "радио от исполнителя ",
        "радио по артисту ",
        "радио по исполнителю ",
        "радио по группе ",
        "радио вокруг исполнителя ",
        "станция исполнителя ",
        "станцию исполнителя ",
        "станция по артисту ",
        "станцию по артисту ",
    ] {
        if let Some(rest) = q.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(("radio".into(), format!("artist:{rest}")));
            }
        }
    }
    for prefix in [
        "радио по песне ",
        "радио из песни ",
        "радио песни ",
        "радио по треку ",
        "радио из трека ",
        "радио трека ",
        "радио от песни ",
        "радио вокруг песни ",
        "радио вокруг трека ",
        "станция по песне ",
        "станцию по песне ",
        "станция вокруг песни ",
    ] {
        if let Some(rest) = q.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(("radio".into(), format!("song:{rest}")));
            }
        }
    }
    if first_starts(q, &["станци", "радиостанц"]) {
        let (_, rest) = split_first(q);
        let rest = rest.trim();
        if !rest.is_empty() {
            return Some(("radio".into(), format!("station:{rest}")));
        }
    }
    for prefix in ["волну ", "волна ", "волны ", "поток "] {
        if let Some(rest) = q.strip_prefix(prefix) {
            let rest = rest.trim();
            if let Some((canonical, _, _)) = genre_word(rest) {
                return Some(("radio".into(), format!("genre:{canonical}")));
            }
            if !rest.is_empty() {
                return Some(("radio".into(), format!("auto:{rest}")));
            }
        }
    }
    if let Some(rest) = q.strip_prefix("радио ") {
        let rest = rest.trim();
        if [
            "для меня",
            "для тебя",
            "в моем вкусе",
            "моя волна",
            "мою волну",
            "моя станция",
            "мою станцию",
        ]
        .contains(&rest)
        {
            return Some(("radio".into(), "personal".into()));
        }
        if let Some((canonical, _, _)) = genre_word(rest) {
            return Some(("radio".into(), format!("genre:{canonical}")));
        }
        if !rest.is_empty() {
            return Some(("radio".into(), format!("auto:{rest}")));
        }
    }
    if let Some(rest) = q.strip_suffix(" радио") {
        if let Some((canonical, _, _)) = genre_word(rest) {
            return Some(("radio".into(), format!("genre:{canonical}")));
        }
    }
    for suffix in [" станцию", " станция", " волну", " волна", " поток"]
    {
        if let Some(rest) = q.strip_suffix(suffix) {
            if let Some((canonical, _, _)) = genre_word(rest) {
                return Some(("radio".into(), format!("genre:{canonical}")));
            }
        }
    }
    None
}
fn for_you_command(q: &str) -> bool {
    let q = q.trim();
    const PHRASES: [&str; 35] = [
        "для меня",
        "для себя",
        "для тебя",
        "мои рекомендации",
        "рекомендации",
        "персональные рекомендации",
        "мои персональные рекомендации",
        "что мне послушать",
        "что послушать",
        "музыку для меня",
        "музыка для меня",
        "музыку для себя",
        "музыку в моем вкусе",
        "музыка в моем вкусе",
        "в моем вкусе",
        "по моему вкусу",
        "под мой вкус",
        "по вкусу",
        "на свой вкус",
        "на мой вкус",
        "по настроению",
        "под настроение",
        "под мое настроение",
        "под мой настрой",
        "мои миксы",
        "миксы для меня",
        "плейлисты для меня",
        "плейлисты для тебя",
        "мой микс",
        "мою подборку",
        "моя подборка",
        "подборка для меня",
        "подборку для меня",
        "сделано для меня",
        "сделано для тебя",
    ];
    if PHRASES.contains(&q) {
        return true;
    }
    first_starts(
        q,
        &["рекоменд", "персональн", "персональные", "миксы", "микс"],
    ) || q.starts_with("что-нибудь для")
        || q.starts_with("что нибудь для")
        || q.starts_with("подборку для")
        || q.starts_with("подборка для")
}
fn recent_command(q: &str) -> bool {
    let q = q.trim();
    const PHRASES: [&str; 24] = [
        "что я слушал",
        "что я слушала",
        "что слушал",
        "что слушала",
        "недавно слушал",
        "недавно слушала",
        "моя история",
        "мою историю",
        "история прослушивания",
        "историю прослушивания",
        "история",
        "историю",
        "недавнее",
        "недавние",
        "недавние треки",
        "недавно игравшее",
        "что играло",
        "что играло вчера",
        "продолжи что я слушал",
        "продолжи вчерашнее",
        "вчерашнее",
        "вчерашнюю музыку",
        "последнее",
        "последние треки",
    ];
    PHRASES.contains(&q)
        || first_starts(q, &["истори", "недавн", "вчерашн"])
        || (q.starts_with("что ") && (q.contains("слушал") || q.contains("слушала")))
        || ((q.contains("слушал") || q.contains("слушала"))
            && (q.contains("котор") || q.starts_with("то что") || q.contains("вчера")))
}
fn library_command(q: &str) -> Option<(String, String)> {
    const SONGS: [&str; 31] = [
        "мои песни",
        "мои треки",
        "моя музыка",
        "мою музыку",
        "музыку",
        "музыка",
        "музыки",
        "песни",
        "треки",
        "композиции",
        "медиатеку",
        "медиатека",
        "мою медиатеку",
        "моя медиатека",
        "всю музыку",
        "всю мою музыку",
        "все мои песни",
        "все мои треки",
        "все из медиатеки",
        "все подряд",
        "музон",
        "музло",
        "музяк",
        "плеер",
        "воспроизведение",
        "всю медиатеку",
        "мою музыку целиком",
        "мою библиотеку",
        "моя библиотека",
        "библиотеку",
        "всю библиотеку",
    ];
    if SONGS.contains(&q) {
        return Some(("library".into(), String::new()));
    }
    const PLAYLISTS: [&str; 12] = [
        "мои плейлисты",
        "мои подборки",
        "мои сборники",
        "плейлисты",
        "мой плейлист",
        "плейлисты из медиатеки",
        "мои плейлисты из apple music",
        "все мои плейлисты",
        "мои плейлисты в apple music",
        "все плейлисты",
        "подборки из медиатеки",
        "мои сборники в apple music",
    ];
    if PLAYLISTS.contains(&q) {
        return Some(("library_playlists".into(), String::new()));
    }
    const ALBUMS: [&str; 6] = [
        "мои альбомы",
        "мои пластинки",
        "альбомы",
        "альбомы из медиатеки",
        "все мои альбомы",
        "мои альбомы в apple music",
    ];
    if ALBUMS.contains(&q) {
        return Some(("library_albums".into(), String::new()));
    }
    const ARTISTS: [&str; 11] = [
        "мои исполнители",
        "мои артисты",
        "мои группы",
        "исполнители",
        "артисты",
        "группы",
        "исполнители из медиатеки",
        "артисты из медиатеки",
        "все мои исполнители",
        "мои исполнители в apple music",
        "моих исполнителей",
    ];
    if ARTISTS.contains(&q) {
        return Some(("library_artists".into(), String::new()));
    }
    for prefix in [
        "мой плейлист ",
        "мою подборку ",
        "моя подборка ",
        "мой сборник ",
        "мой микс ",
        "моя музыка ",
    ] {
        if let Some(rest) = q.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(("library_playlist".into(), rest.into()));
            }
        }
    }
    if let Some(rest) = q.strip_prefix("плейлист ") {
        let rest = rest.trim();
        for suffix in [" из моей медиатеки", " из медиатеки", " из моих плейлистов"]
        {
            if let Some(name) = rest.strip_suffix(suffix) {
                let name = name.trim();
                if !name.is_empty() {
                    return Some(("library_playlist".into(), name.into()));
                }
            }
        }
    }
    None
}
fn artist_albums_command(q: &str) -> Option<(String, String)> {
    for prefix in [
        "все альбомы ",
        "все альбомы исполнителя ",
        "все альбомы артиста ",
        "альбомы исполнителя ",
        "альбомы артиста ",
        "альбомы группы ",
        "все песни исполнителя ",
        "все песни артиста ",
        "все песни группы ",
        "все треки исполнителя ",
        "все треки артиста ",
        "все треки ",
        "дискография ",
        "дискографию ",
        "вся дискография ",
        "всю дискографию ",
        "полная дискография ",
        "полную дискографию ",
        "вся коллекция ",
        "полная коллекция ",
        "все песни ",
        "альбомы ",
    ] {
        if let Some(rest) = q.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(("artist_albums".into(), rest.into()));
            }
        }
    }
    None
}
/// Everything that is not a single track, album, artist or playlist: radio,
/// charts, genres, personal recommendations, the library as a whole and the
/// listening history.
fn browse_command(q: &str) -> Option<(String, String)> {
    let q = q.trim();
    if let Some(command) = charts_command(q) {
        return Some(command);
    }
    if let Some(command) = radio_command(q) {
        return Some(command);
    }
    if for_you_command(q) {
        return Some(("for_you".into(), String::new()));
    }
    if recent_command(q) {
        return Some(("recent".into(), String::new()));
    }
    if let Some(command) = library_command(q) {
        return Some(command);
    }
    if let Some(command) = artist_albums_command(q) {
        return Some(command);
    }
    if let Some((canonical, _, _)) = genre_word(q) {
        return Some(("genre".into(), canonical.into()));
    }
    None
}
fn like_phrase(text: &str) -> bool {
    const EXACT: [&str; 39] = [
        "нравится",
        "очень нравится",
        "мне нравится",
        "мне очень нравится",
        "мне так нравится",
        "лайк",
        "лайкни",
        "лайкни песню",
        "лайкни трек",
        "поставь лайк",
        "поставь лайк этой песне",
        "залайкай",
        "в любимые",
        "в избранное",
        "добавь в любимые",
        "добавь в избранное",
        "добавь песню в избранное",
        "сохрани в любимые",
        "в сердечко",
        "сердечко",
        "эта песня классная",
        "классная песня",
        "классный трек",
        "классная композиция",
        "супер песня",
        "кайфовая песня",
        "огонь трек",
        "мне зашла",
        "мне зашло",
        "зашла песня",
        "зашел трек",
        "эта песня мне нравится",
        "трек мне нравится",
        "песня мне нравится",
        "мне эта песня нравится",
        "лайкни этот трек",
        "лайкни эту песню",
        "поставь сердечко",
        "поставь сердечко этой песне",
    ];
    if EXACT.contains(&text) {
        return true;
    }
    for prefix in [
        "мне очень нравится ",
        "мне так нравится ",
        "мне нравится ",
        "очень нравится ",
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            if [
                "эта песня",
                "этот трек",
                "эта композиция",
                "песня",
                "трек",
                "композиция",
            ]
            .contains(&rest.trim())
            {
                return true;
            }
        }
    }
    false
}
fn dislike_phrase(text: &str) -> bool {
    const EXACT: [&str; 29] = [
        "мне не нравится",
        "не нравится",
        "мне не нравится эта песня",
        "мне не нравится этот трек",
        "дизлайк",
        "поставь дизлайк",
        "поставь дизлайк этой песне",
        "дизлайкни",
        "дизлайкни песню",
        "дизлайкни трек",
        "не включай больше эту песню",
        "больше не включай эту песню",
        "убери из любимых",
        "убери из избранного",
        "мне не зашла",
        "мне не зашло",
        "не зашла",
        "не зашло",
        "фу",
        "ужасная песня",
        "плохая песня",
        "не хочу больше эту песню",
        "не хочу эту песню",
        "эта песня мне не нравится",
        "трек мне не нравится",
        "песня мне не нравится",
        "мне эта песня не нравится",
        "больше не включай",
        "больше не включай эту",
    ];
    if EXACT.contains(&text) {
        return true;
    }
    for prefix in ["мне не нравится ", "не нравится "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            if [
                "эта песня",
                "этот трек",
                "эта композиция",
                "песня",
                "трек",
                "композиция",
            ]
            .contains(&rest.trim())
            {
                return true;
            }
        }
    }
    text.starts_with("не включай") && (text.contains(" эту") || text.contains(" больше"))
}
fn pause_phrase(text: &str) -> bool {
    const EXACT: [&str; 29] = [
        "пауза",
        "стоп",
        "стоп музыка",
        "стоп музыку",
        "стоп плеер",
        "хватит",
        "тишина",
        "замолчи",
        "умолкни",
        "остановись",
        "перестань",
        "достаточно",
        "хорош",
        "стопэ",
        "выключи",
        "выключи музыку",
        "выключи плеер",
        "отключи музыку",
        "останови музыку",
        "останови плеер",
        "хватит музыки",
        "хватит играть",
        "достаточно музыки",
        "не играй",
        "не надо музыку",
        "пауза музыку",
        "поставь паузу",
        "поставь на паузу",
        "поставь музыку на паузу",
    ];
    if EXACT.contains(&text) {
        return true;
    }
    for prefix in ["хватит ", "достаточно "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            if ["музыки", "играть", "этой музыки", "эту музыку"].contains(&rest.trim())
            {
                return true;
            }
        }
    }
    let (first, rest) = split_first(text);
    if word_starts(first, &["выключ", "отключ", "останов"]) {
        return rest.is_empty()
            || [
                "музыку",
                "музыка",
                "плеер",
                "воспроизведение",
                "это",
                "все",
                "всё",
                "пожалуйста",
                "трек",
                "песню",
            ]
            .contains(&rest.trim());
    }
    false
}
fn announce_phrase(text: &str) -> bool {
    ["название песни", "название трека", "что это играет"].contains(&text)
        || [
            "что играет",
            "что сейчас играет",
            "что сейчас",
            "что за песня",
            "что за трек",
            "что за музыка",
            "что за композиция",
            "что за исполнитель",
            "что за группа",
            "что за артист",
            "какая песня",
            "какую песню",
            "как называется песня",
            "как называется трек",
            "кто поет",
            "кто это поет",
            "кто исполнитель",
            "назови песню",
            "назови трек",
            "скажи что играет",
            "что слушаем",
            "что это за песня",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
}
fn resume_phrase(text: &str) -> bool {
    let (first, rest) = split_first(text);
    if word_starts(first, &["продолж", "возобнов"]) {
        return rest.is_empty()
            || [
                "музыку",
                "музыка",
                "играть",
                "играй",
                "дальше",
                "с места",
                "с того же места",
                "с этого места",
                "с того места",
                "с текущего места",
                "пожалуйста",
                "песню",
                "трек",
            ]
            .contains(&rest);
    }
    const EXACT: [&str; 25] = [
        "играй",
        "играй дальше",
        "дальше играй",
        "поехали",
        "погнали",
        "поехали дальше",
        "погнали дальше",
        "давай дальше",
        "сними с паузы",
        "с паузы",
        "включи обратно",
        "верни музыку",
        "дай музыку",
        "не останавливайся",
        "не останавливай",
        "продолжаем",
        "продолжайте",
        "включи эту песню",
        "включи этот трек",
        "включи эту",
        "включи этот",
        "поставь эту песню",
        "поставь этот трек",
        "включи текущую песню",
        "включи текущий трек",
    ];
    EXACT.contains(&text)
}
fn next_phrase(text: &str) -> bool {
    let (first, rest) = split_first(text);
    if word_starts(first, &["следующ", "пропуст", "скип"]) {
        return true;
    }
    let rest = rest.trim();
    if word_starts(first, &["дальше"]) {
        return rest.is_empty() || ["песню", "трек", "музыку", "играй"].contains(&rest);
    }
    if word_starts(first, &["переключ"]) {
        return rest.is_empty();
    }
    if word_starts(first, &["смени", "сменить"]) {
        return rest.is_empty() || ["песню", "трек", "музыку"].contains(&rest);
    }
    if word_starts(first, &["другую", "другой", "другое", "другие"]) {
        return rest.is_empty() || ["песню", "трек", "музыку"].contains(&rest);
    }
    [
        "не эту",
        "не эту песню",
        "не хочу эту",
        "не хочу эту песню",
        "убери эту",
        "убери эту песню",
        "дай другую",
        "дай следующий",
        "дай следующий трек",
    ]
    .contains(&text)
}
fn previous_phrase(text: &str) -> bool {
    let (first, rest) = split_first(text);
    if word_starts(first, &["предыдущ"]) {
        return true;
    }
    let rest = rest.trim();
    if word_starts(first, &["назад"]) {
        return rest.is_empty() || ["песню", "трек"].contains(&rest);
    }
    if word_starts(first, &["верни", "вернись", "обратно"]) {
        return rest.is_empty() || ["песню", "трек", "назад"].contains(&rest);
    }
    text == "перемотай назад"
}
fn similar_phrase(text: &str) -> bool {
    const EXACT: [&str; 14] = [
        "похожие",
        "похожее",
        "похожую музыку",
        "похожая музыка",
        "похожий трек",
        "похожую песню",
        "что-то похожее",
        "что нибудь похожее",
        "в том же духе",
        "такого же",
        "еще такое",
        "ещё такое",
        "еще такого",
        "ещё такого",
    ];
    if EXACT.contains(&text) {
        return true;
    }
    let (first, rest) = split_first(text);
    word_starts(first, &["похож"])
        && (rest.is_empty() || ["песни", "песню", "трек", "музыку", "музыка"].contains(&rest))
}
fn restart_phrase(text: &str) -> bool {
    const EXACT: [&str; 12] = [
        "повтори",
        "повтори песню",
        "повтори трек",
        "еще раз",
        "ещё раз",
        "сначала",
        "с начала",
        "заново",
        "по новой",
        "включи заново",
        "перемотай в начало",
        "перемотай на начало",
    ];
    EXACT.contains(&text)
}
fn transport_intent(text: &str) -> Option<&'static str> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if like_phrase(text) {
        return Some("like");
    }
    if dislike_phrase(text) {
        return Some("dislike");
    }
    if pause_phrase(text) {
        return Some("pause");
    }
    if announce_phrase(text) {
        return Some("announce_now");
    }
    if resume_phrase(text) {
        return Some("resume");
    }
    if next_phrase(text) {
        return Some("next");
    }
    if previous_phrase(text) {
        return Some("previous");
    }
    if similar_phrase(text) {
        return Some("similar");
    }
    None
}
fn is_transport_action(action: &str) -> bool {
    matches!(
        action,
        "pause"
            | "stop"
            | "resume"
            | "next"
            | "previous"
            | "similar"
            | "like"
            | "dislike"
            | "announce_now"
            | "seek"
    )
}
fn is_music_any(text: &str) -> bool {
    const WORDS: [&str; 16] = [
        "музыку",
        "музыка",
        "музыки",
        "музычке",
        "музон",
        "музло",
        "музяк",
        "плеер",
        "плеере",
        "воспроизведение",
        "мою музыку",
        "всю музыку",
        "всю мою музыку",
        "медиатеку",
        "медиатека",
        "всю медиатеку",
    ];
    WORDS.contains(&text)
}
fn is_anything(text: &str) -> bool {
    const WORDS: [&str; 17] = [
        "что-нибудь",
        "что нибудь",
        "чего-нибудь",
        "чего нибудь",
        "что-то",
        "что то",
        "что хочешь",
        "что хочешь послушать",
        "на свой вкус",
        "на твой вкус",
        "по вкусу",
        "как хочешь",
        "любое",
        "любую",
        "песню",
        "трек",
        "композицию",
    ];
    WORDS.contains(&text)
}
fn is_style_fallback(text: &str) -> bool {
    [
        "шансон",
        "русский шансон",
        "фонк",
        "phonk",
        "ретро",
        "советская эстрада",
        "русский рок",
        "кавказская музыка",
    ]
    .contains(&text)
}
fn media_noun_command(payload: &str) -> Option<(String, String)> {
    let (first, rest) = split_first(payload);
    let mut first = first;
    let mut rest = rest.trim();
    if word_starts(first, &["плей"]) && rest.starts_with("лист ") {
        first = "плейлист";
        rest = rest[5..].trim();
    }
    const NOUNS: &[(&[&str], &str)] = &[
        (
            &[
                "песн",
                "песенк",
                "трек",
                "треч",
                "композиц",
                "мелоди",
                "композишн",
            ],
            "play",
        ),
        (&["альбом", "пластинк", "lp"], "album"),
        (
            &["плейлист", "подборк", "сборник", "сборничек", "микс"],
            "playlist",
        ),
        (
            &[
                "исполнител",
                "артист",
                "артистк",
                "групп",
                "певец",
                "певц",
                "певиц",
                "коллектив",
                "дуэт",
                "банду",
                "бэнд",
            ],
            "artist",
        ),
        (&["жанр", "стил", "направлени"], "genre"),
        (&["чарт", "топ", "хит", "популярн", "тренд"], "charts"),
        (&["радио", "радиостанц", "станци", "волн"], "radio"),
    ];
    for (stems, action) in NOUNS {
        if word_starts(first, stems) {
            if rest.is_empty() {
                return None;
            }
            let rest = rest.strip_prefix("под названием ").unwrap_or(rest).trim();
            if rest.is_empty() {
                return None;
            }
            return Some(((*action).to_string(), rest.to_string()));
        }
    }
    None
}
/// Turn the payload after a request verb into a command.
fn play_from_payload(payload: &str) -> Option<(String, String)> {
    let payload = payload.trim();
    if payload.is_empty() {
        return None;
    }
    let payload = strip_boost_tail(strip_service_suffix(payload)).trim();
    let payload = payload.strip_prefix("на ").unwrap_or(payload).trim();
    if let Some(action) = transport_intent(payload) {
        return Some((action.into(), String::new()));
    }
    if restart_phrase(payload) {
        return Some(("seek".into(), "0".into()));
    }
    if let Some(command) = browse_command(payload) {
        return Some(command);
    }
    if favorites_command(payload) {
        return Some(("favorites".into(), String::new()));
    }
    for (prefix, action) in [
        ("песни из плейлиста ", "playlist"),
        ("треки из плейлиста ", "playlist"),
        ("музыка из плейлиста ", "playlist"),
        ("песни из альбома ", "album"),
        ("треки из альбома ", "album"),
    ] {
        if let Some(rest) = payload.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some((action.into(), rest.into()));
            }
        }
    }
    for prefix in [
        "музыку ",
        "музыка ",
        "музон ",
        "музло ",
        "музяк ",
        "музычку ",
    ] {
        if let Some(rest) = payload.strip_prefix(prefix) {
            let rest = rest.trim();
            if rest.is_empty() {
                return Some(("library".into(), String::new()));
            }
            return play_from_payload(rest);
        }
    }
    for prefix in ["песни ", "треки ", "композиции "] {
        if let Some(rest) = payload.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(("artist_albums".into(), rest.into()));
            }
        }
    }
    if let Some(command) = media_noun_command(payload) {
        return Some(command);
    }
    if is_music_any(payload) {
        return Some(("library".into(), String::new()));
    }
    if is_anything(payload) {
        return Some(("for_you".into(), String::new()));
    }
    if is_style_fallback(payload) {
        // No such genre in the Apple catalog: the genre action falls back to
        // an editorial playlist with this name.
        return Some(("genre".into(), payload.into()));
    }
    Some(("auto".into(), payload.into()))
}
/// Polite and desire frames people put before the request verb.
fn strip_polite(text: &str) -> (&str, bool) {
    const DESIRE: [&str; 27] = [
        "давай-ка ",
        "давай ка ",
        "давай ",
        "хотел бы ",
        "хотела бы ",
        "хотелось бы ",
        "хочу ",
        "я хочу ",
        "мне бы ",
        "мне ",
        "нам ",
        "а можно ",
        "можно ",
        "погнали ",
        "поехали ",
        "дай-ка ",
        "дай ",
        "ну-ка ",
        "ну ка ",
        "ну что ",
        "а что ",
        "может быть ",
        "может ",
        "ну ",
        "так ",
        "а ",
        "и ",
    ];
    const PLAIN: [&str; 25] = [
        "пожалуйста ",
        "плиз ",
        "пж ",
        "будь добра ",
        "будь добр ",
        "будь так добра ",
        "будь так добр ",
        "будьте добры ",
        "будьте любезны ",
        "будьте так добры ",
        "будь другом ",
        "если можно ",
        "если не сложно ",
        "если несложно ",
        "если тебе не сложно ",
        "сделай одолжение ",
        "попросить ",
        "уже ",
        "можешь ",
        "можете ",
        "не мог бы ты ",
        "не могла бы ты ",
        "не могли бы вы ",
        "разреши ",
        "разрешите ",
    ];
    let mut text = text.trim_start();
    let mut implicit = false;
    loop {
        let mut matched = false;
        for phrase in PLAIN {
            if let Some(rest) = text.strip_prefix(phrase) {
                text = rest.trim_start();
                matched = true;
                break;
            }
        }
        if !matched {
            for phrase in DESIRE {
                if let Some(rest) = text.strip_prefix(phrase) {
                    text = rest.trim_start();
                    implicit = true;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            break;
        }
    }
    (text, implicit)
}
/// Verbs that start or resume music. Stems are long enough to survive the
/// Russian endings (включи/включить/включай/включаем) without matching nouns.
const PLAY_STEMS: [&str; 23] = [
    "включ",
    "постав",
    "ставь",
    "ставим",
    "ставите",
    "ставить",
    "вруб",
    "запуст",
    "запуск",
    "играй",
    "играт",
    "играем",
    "поигра",
    "сыгра",
    "слуша",
    "послуша",
    "завод",
    "завед",
    "бодн",
    "навал",
    "крути",
    "крутим",
    "крутить",
];
fn strip_play_word(text: &str) -> Option<&str> {
    let (first, rest) = split_first(text);
    if word_starts(first, &["переключ"]) {
        let Some(after) = rest.strip_prefix("на ") else {
            return None;
        };
        return (looks_like_music(after) || transport_intent(after).is_some()).then_some(after);
    }
    word_starts(first, &PLAY_STEMS).then_some(rest)
}
struct StartRequest<'a> {
    payload: &'a str,
    implicit: bool,
}
fn strip_service_suffix(mut text: &str) -> &str {
    for suffix in [
        " в apple music",
        " на apple music",
        " в эпл мьюзик",
        " в эпл мюзик",
        " в apple music.",
    ] {
        if let Some(rest) = text.strip_suffix(suffix) {
            text = rest.trim();
        }
    }
    text
}
fn strip_boost_tail(mut text: &str) -> &str {
    for suffix in [" на всю", " на полную", " на всю громкость"] {
        if let Some(rest) = text.strip_suffix(suffix) {
            text = rest.trim();
        }
    }
    text
}
fn start_request(text: &str) -> Option<StartRequest<'_>> {
    let mut text = text.trim();
    let mut implicit = false;
    let mut explicit = false;
    loop {
        let before = text;
        let (rest, desire) = strip_polite(text);
        implicit |= desire;
        text = rest;
        if let Some(after) = strip_play_word(text) {
            explicit = true;
            text = after;
            continue;
        }
        if text == before {
            break;
        }
    }
    if !explicit && !implicit {
        return None;
    }
    let payload = strip_boost_tail(strip_service_suffix(strip_fillers(text).trim())).trim();
    if payload.is_empty() {
        return None;
    }
    Some(StartRequest { payload, implicit })
}
fn looks_like_music(payload: &str) -> bool {
    if transport_intent(payload).is_some()
        || browse_command(payload).is_some()
        || favorites_command(payload)
        || media_noun_command(payload).is_some()
        || is_music_any(payload)
        || is_anything(payload)
        || is_style_fallback(payload)
    {
        return true;
    }
    first_starts(
        payload,
        &[
            "песн",
            "трек",
            "треч",
            "альбом",
            "плейлист",
            "подборк",
            "сборник",
            "исполнител",
            "артист",
            "групп",
            "радио",
            "станци",
            "волн",
            "чарт",
            "топ",
            "хит",
            "жанр",
            "стил",
            "музык",
            "музон",
            "музл",
        ],
    )
}
fn start_command(text: &str, recent: bool) -> Option<(String, String)> {
    let request = start_request(text)?;
    if request.implicit && !looks_like_music(request.payload) {
        return None;
    }
    let command = play_from_payload(request.payload)?;
    if !recent && is_transport_action(&command.0) {
        return None;
    }
    Some(command)
}
fn request_suffix(text: &str) -> Option<&str> {
    const SUFFIXES: [&str; 9] = [
        " хочу",
        " хочется",
        " хочу послушать",
        " хочу услышать",
        " давай",
        " можно",
        " плиз",
        " дай",
        " дайте",
    ];
    for suffix in SUFFIXES {
        if let Some(rest) = text.strip_suffix(suffix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    if let Some((head, last)) = text.rsplit_once(' ') {
        let head = head.trim();
        // "что я слушал" is not a trailing request verb: past tense forms
        // (слушал/включал/ставил) must not be stripped.
        let past = last.ends_with('л')
            || last.ends_with("ла")
            || last.ends_with("ло")
            || last.ends_with("ли");
        if !head.is_empty() && !past && word_starts(last, &PLAY_STEMS) {
            return Some(head);
        }
    }
    None
}
pub fn parse(text: &str, recent: bool) -> Option<(String, String)> {
    let text = clean(text);
    if text.is_empty() || text.chars().count() > 500 || text.contains("навык") {
        return None;
    }
    if let Some(mode) = mode_command(&text) {
        return Some(("mode".into(), mode.into()));
    }
    if let Some(shuffle) = shuffle_command(&text) {
        return Some(("shuffle".into(), shuffle.into()));
    }
    if let Some(query) = lyrics_command(&text) {
        return Some(("lyrics".into(), query.into()));
    }
    if let Some(query) = smart_command(&text) {
        return Some(("smart".into(), query.into()));
    }
    let transport = match text.as_str() {
        "мне нравится"
        | "мне нравится эта песня"
        | "мне нравится этот трек"
        | "нравится"
        | "лайк"
        | "поставь лайк"
        | "поставь лайк этой песне"
        | "лайкни"
        | "лайкни песню"
        | "добавь в избранное"
        | "добавь песню в избранное"
        | "добавь в любимые" => Some("like"),
        "мне не нравится"
        | "мне не нравится эта песня"
        | "не нравится"
        | "мне не нравится этот трек"
        | "дизлайк"
        | "поставь дизлайк"
        | "поставь дизлайк этой песне"
        | "дизлайкни"
        | "дизлайкни песню"
        | "не включай больше эту песню"
        | "больше не включай эту песню" => Some("dislike"),
        "пауза"
        | "стоп"
        | "хватит"
        | "выключи музыку"
        | "останови музыку"
        | "поставь на паузу"
        | "поставь музыку на паузу" => Some("pause"),
        "включи похожие" | "включи похожую музыку" => {
            Some("similar")
        }
        _ => None,
    };
    if let Some(action) = transport {
        return recent.then(|| (action.into(), String::new()));
    }
    if let Some(action) = transport_intent(&text) {
        return recent.then(|| (action.into(), String::new()));
    }
    if restart_phrase(&text) {
        return recent.then(|| ("seek".into(), "0".into()));
    }
    if favorites_command(&text) {
        return Some(("favorites".into(), String::new()));
    }
    if let Some(payload) = request_suffix(&text) {
        if let Some(command) = play_from_payload(payload) {
            if recent || !is_transport_action(&command.0) {
                return Some(command);
            }
        }
    }
    if let Some(command) = browse_command(&text) {
        return Some(command);
    }
    if let Some(command) = start_command(&text, recent) {
        return Some(command);
    }
    // Explicit search precedes transport words, so a song called "Дальше" is searchable.
    for prefix in [
        "поставь ",
        "включи ",
        "включи-ка ",
        "вруби ",
        "играй ",
        "сыграй ",
        "хочу послушать песню ",
        "хочу послушать ",
        "хочу услышать ",
    ] {
        if let Some(query) = text.strip_prefix(prefix) {
            let mut q = strip_fillers(query).to_string();
            for suffix in [
                " в apple music",
                " на apple music",
                " в эпл мьюзик",
                " в эпл мюзик",
            ] {
                if let Some(value) = q.strip_suffix(suffix) {
                    q = value.into();
                }
            }
            if ["следующую", "следующую песню", "следующий трек"].contains(&q.as_str())
            {
                return recent.then(|| ("next".into(), String::new()));
            }
            if ["предыдущую", "предыдущую песню", "предыдущий трек"].contains(&q.as_str())
            {
                return recent.then(|| ("previous".into(), String::new()));
            }
            if [
                "музыку",
                "музыка",
                "мою музыку",
                "мои песни",
                "медиатеку",
                "всю музыку",
                "всю мою музыку",
                "что-нибудь",
            ]
            .contains(&q.as_str())
            {
                return Some(("library".into(), String::new()));
            }
            if let Some(command) = browse_command(&q) {
                return Some(command);
            }
            for (p, action) in [
                ("песню ", "play"),
                ("трек ", "play"),
                ("композицию ", "play"),
                ("альбом ", "album"),
                ("плейлист ", "playlist"),
                ("подборку ", "playlist"),
                ("исполнителя ", "artist"),
            ] {
                if let Some(value) = q.strip_prefix(p) {
                    return (!value.trim().is_empty())
                        .then(|| (action.into(), value.trim().into()));
                }
            }
            // A transport phrase without a recent queue must not turn into a
            // search for the words "похожее" or "повтори".
            if transport_intent(&q).is_some() || restart_phrase(&q) {
                return None;
            }
            // Native home/system requests are filtered by the router, before auto search.
            return (!q.is_empty()).then(|| ("auto".into(), q));
        }
    }
    let action = if [
        "пауза",
        "стоп",
        "хватит",
        "выключи музыку",
        "останови музыку",
        "поставь на паузу",
        "поставь музыку на паузу",
    ]
    .contains(&text.as_str())
    {
        "pause"
    } else if text.starts_with("продолж")
        || ["играй", "возобнови", "возобнови музыку", "сними с паузы"].contains(&text.as_str())
    {
        "resume"
    } else if text.starts_with("следующ") || text == "дальше" {
        "next"
    } else if text.starts_with("предыдущ") || text == "назад" {
        "previous"
    } else if [
        "что играет",
        "что сейчас играет",
        "что за песня",
        "что за песня сейчас играет",
        "какая песня играет",
        "кто поет",
    ]
    .contains(&text.as_str())
    {
        "announce_now"
    } else if ["включи похожие", "похожие песни", "включи похожую музыку"].contains(&text.as_str())
    {
        "similar"
    } else {
        return None;
    };
    recent.then(|| (action.into(), String::new()))
}
#[derive(Default)]
struct Requests(std::collections::VecDeque<String>);
impl Requests {
    fn duplicate(&mut self, id: Option<&str>) -> bool {
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return false;
        };
        if self.0.iter().any(|old| old == id) {
            return true;
        }
        self.0.push_back(id.into());
        if self.0.len() > 32 {
            self.0.pop_front();
        }
        false
    }
}
struct Routing {
    requests: Requests,
    last_text: String,
    last_at: Instant,
}
#[derive(Clone)]
struct Voice {
    shared: Shared,
    routing: Arc<Mutex<Routing>>,
}
impl Voice {
    async fn accept(&self, state: u64, text: &str, id: Option<&str>) {
        self.shared.speech.send_replace(state);
        if state == 1 {
            self.shared
                .duck
                .send_replace(Some(Instant::now() + Duration::from_secs(15)));
        }
        if state == 0 {
            self.shared.duck.send_replace(None);
        }
        if state != 3 || text.is_empty() {
            return;
        }
        let mut routing = self.routing.lock().await;
        if routing.requests.duplicate(id) {
            return;
        }
        let normalized = clean(text);
        if normalized == routing.last_text && routing.last_at.elapsed() < Duration::from_secs(3) {
            return;
        }
        routing.last_text = normalized;
        routing.last_at = Instant::now();
        let view = self.shared.view.read().await;
        let recent = view.state == "playing"
            || view
                .last_started
                .is_some_and(|at| at.elapsed() < Duration::from_secs(3600));
        let airplay = view.airplay;
        let station_owned = view.station_owns_transport(&self.shared.config);
        let queued = view.queue.current.is_some();
        drop(view);
        let candidate = parse(text, recent);
        // Quasar's own commands (clock, alarms, timers, weather, volume,
        // Bluetooth, the Yandex smart home) must reach Alice untouched. This is
        // the fix for "включи часы" being treated as an Apple Music search.
        if crate::intent::station_intent(
            text,
            candidate.as_ref().map(|(action, _)| action.as_str()),
        ) {
            println!("voice route=station");
            return;
        }
        if candidate.is_none() && parse(text, true).is_some() {
            return;
        }
        // "native" mode means Apple Music stays completely out of the way: Alice
        // and Yandex Music answer everything themselves, and only the mode switch
        // is ours. AirPlay keeps working as a transport either way.
        let mode = self.shared.view.read().await.mode.clone();
        if mode == "native"
            && candidate
                .as_ref()
                .is_some_and(|(action, _)| action.as_str() != "mode")
        {
            return;
        }

        if let Some((action, query)) = candidate {
            if station_owned && action != "mode" && !crate::player::station_selection(&action) {
                return;
            }
            if airplay && !takeover(&action, queued, &mode) {
                return;
            }
            let Ok(permit) = self.shared.tx.try_reserve() else {
                return;
            };
            // Claim only recognized music requests, before searching or speaking.
            // Native weather/home requests returned above remain untouched.
            // For pause/stop leave Alice's short confirmation alone: cancelling
            // it races with the wake-word spotter and can leave "Алиса" deaf.
            if !matches!(action.as_str(), "pause" | "stop")
                && wire::cancel_dialog(self.shared.config.recognition_port)
                    .await
                    .is_err()
            {
                eprintln!("music_cancel_failed");
                return;
            }
            let revision = self.shared.begin_intent(&action);
            println!("voice action={action} source=final_text");
            permit.send(Job {
                action: action.clone(),
                query,
                voice: true,
                reply: None,
                at: routing.last_at,
                revision,
            });
        }
    }
    async fn run(self) {
        loop {
            let result: anyhow::Result<()> = async {
                let mut socket = tokio::net::TcpStream::connect((
                    "127.0.0.1",
                    self.shared.config.recognition_port,
                ))
                .await?;
                let mut initial = true;
                loop {
                    let frame = wire::read_frame(&mut socket).await?;
                    if let Some((state, text)) = wire::recognition(&frame)? {
                        let body = wire::get_bytes(&frame, 252)?.unwrap_or_default();
                        let id =
                            wire::get_bytes(&body, 7)?.and_then(|id| String::from_utf8(id).ok());
                        if initial {
                            initial = false;
                            self.shared.speech.send_replace(state);
                            if !text.is_empty() {
                                self.routing.lock().await.requests.duplicate(id.as_deref());
                            }
                            continue;
                        }
                        self.accept(state, &text, id.as_deref()).await;
                    }
                }
            }
            .await;
            if result.is_err() {
                self.shared.speech.send_replace(u64::MAX);
                self.shared.duck.send_replace(None);
                eprintln!("recognition_reconnect");
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}
pub fn start(shared: Shared) {
    tokio::spawn(
        Voice {
            shared,
            routing: Arc::new(Mutex::new(Routing {
                requests: Requests::default(),
                last_text: String::new(),
                last_at: Instant::now(),
            })),
        }
        .run(),
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn airplay_keeps_only_real_music_requests() {
        for action in [
            "play",
            "auto",
            "artist",
            "album",
            "playlist",
            "library",
            "favorites",
            "similar",
        ] {
            assert!(takeover(action, false, "native"), "{action}");
        }
        assert!(takeover("resume", true, "native"));
        // "продолжи" with nothing queued must never end the phone's session.
        assert!(!takeover("resume", false, "native"));
        for action in [
            "pause",
            "stop",
            "next",
            "previous",
            "like",
            "dislike",
            "announce_now",
        ] {
            assert!(!takeover(action, true, "native"), "{action}");
        }
    }
    #[test]
    fn apple_mode_takes_every_music_command() {
        for action in [
            "play",
            "auto",
            "pause",
            "stop",
            "next",
            "previous",
            "like",
            "dislike",
            "resume",
            "announce_now",
            "mode",
        ] {
            assert!(takeover(action, false, "apple"), "{action}");
            assert!(takeover(action, true, "apple"), "{action}");
        }
        // The mode switch itself is always ours, even during AirPlay.
        assert!(takeover("mode", false, "native"));
    }
    #[test]
    fn favourites_are_recognised_in_any_wording() {
        for text in [
            "включи любимые треки",
            "поставь любимые песни",
            "вруби избранное",
            "запусти мои лайки",
            "включи понравившиеся песни",
            "любимые треки",
            "мои лайки",
            "включи избранные треки",
            "включи треки которые мне нравятся",
            "хочу послушать любимые песни",
            "включи лайкнутые",
            "включи моё избранное",
        ] {
            assert_eq!(
                parse(text, false).map(|(action, _)| action),
                Some("favorites".into()),
                "{text}"
            );
        }
        // Library is still its own thing.
        assert_eq!(
            parse("включи мою музыку", false).map(|(action, _)| action),
            Some("library".into())
        );
    }
    #[test]
    fn shuffle_phrases_are_recognised() {
        for text in [
            "включи случайный порядок",
            "перемешай",
            "перемешай песни",
            "включи перемешивание",
            "случайно",
            "в случайном порядке",
            "играй в случайном порядке",
            "шаффл",
            "вперемешку",
        ] {
            assert_eq!(shuffle_command(text), Some("on"), "{text}");
            assert_eq!(
                parse(text, false).map(|(action, arg)| (action, arg)),
                Some(("shuffle".into(), "on".into())),
                "{text}"
            );
        }
        for text in [
            "выключи случайный порядок",
            "играй по порядку",
            "по порядку",
            "подряд",
            "без шаффла",
            "в обычном порядке",
        ] {
            assert_eq!(shuffle_command(text), Some("off"), "{text}");
        }
        assert_eq!(shuffle_command("включи песню"), None);
    }
    #[test]
    fn mode_phrases_switch_the_source() {
        for text in [
            "слушаем apple music",
            "включаем apple music",
            "включи apple music",
            "режим apple music",
        ] {
            assert_eq!(mode_command(text), Some("apple"), "{text}");
            assert_eq!(
                parse(text, false).map(|(action, arg)| (action, arg)),
                Some(("mode".into(), "apple".into())),
                "{text}"
            );
        }
        for text in [
            "слушаем яндекс музыку",
            "включаем яндекс музыку",
            "верни яндекс музыку",
            "режим яндекс музыка",
        ] {
            assert_eq!(mode_command(text), Some("native"), "{text}");
        }
        // A song search must not be mistaken for a mode switch.
        assert_eq!(mode_command("включи песню"), None);
    }
    #[test]
    fn filler_words_stay_out_of_the_query() {
        for text in [
            "включи мне песню Babydoll",
            "включи пожалуйста песню Babydoll",
            "поставь мне трек Babydoll",
            "вруби песню Babydoll",
        ] {
            assert_eq!(
                parse(text, true),
                Some(("play".into(), "babydoll".into())),
                "{text}"
            );
        }
        assert_eq!(
            parse("включи мне Babydoll", true),
            Some(("auto".into(), "babydoll".into()))
        );
        assert_eq!(
            parse("хочу послушать песню Babydoll", true),
            Some(("play".into(), "babydoll".into()))
        );
    }
    #[test]
    fn recipe_commands_and_search() {
        for (prefix, action) in [
            ("песню ", "play"),
            ("альбом ", "album"),
            ("плейлист ", "playlist"),
            ("исполнителя ", "artist"),
            ("", "auto"),
        ] {
            assert_eq!(
                parse(&format!("Алиса, включи {prefix}Babydoll"), false),
                Some((action.into(), "babydoll".into()))
            );
        }
        assert_eq!(
            parse("включи песню Дальше", true),
            Some(("play".into(), "дальше".into()))
        );
        assert_eq!(parse("поставь мою музыку", false).unwrap().0, "library");
        assert_eq!(
            parse("Алиса, включи понравившиеся песни", false).unwrap().0,
            "favorites"
        );
        assert!(parse("мне нравится погода", true).is_none());
        assert_eq!(
            parse("включи песню Мне нравится", true).unwrap(),
            ("play".into(), "мне нравится".into())
        );
        for (text, action) in [
            ("Алиса, лайк", "like"),
            ("Алиса лайк, пожалуйста", "like"),
            ("поставь лайк", "like"),
            ("поставь лайк этой песне", "like"),
            ("лайкни", "like"),
            ("лайкни песню", "like"),
            ("добавь песню в избранное", "like"),
            ("добавь в любимые", "like"),
            ("мне нравится этот трек", "like"),
            ("Алиса, дизлайк", "dislike"),
            ("поставь дизлайк", "dislike"),
            ("поставь дизлайк этой песне", "dislike"),
            ("дизлайкни", "dislike"),
            ("дизлайкни песню", "dislike"),
            ("мне не нравится этот трек", "dislike"),
            ("не включай больше эту песню", "dislike"),
            ("мне нравится", "like"),
            ("мне не нравится", "dislike"),
            ("добавь в избранное", "like"),
            ("больше не включай эту песню", "dislike"),
            ("пауза", "pause"),
            ("продолжи", "resume"),
            ("дальше", "next"),
            ("назад", "previous"),
            ("что играет", "announce_now"),
        ] {
            assert_eq!(parse(text, true).unwrap().0, action);
            assert!(parse(text, false).is_none());
        }
    }
    #[test]
    fn request_is_only_handled_once() {
        let mut ids = Requests::default();
        assert!(!ids.duplicate(Some("one")));
        assert!(!ids.duplicate(Some("two")));
        assert!(ids.duplicate(Some("one")));
    }
    #[test]
    fn radio_phrases_choose_the_right_station() {
        for (text, expected) in [
            ("включи мою станцию", "personal"),
            ("включи мою волну", "personal"),
            ("включи радио", "personal"),
            ("включи личное радио", "personal"),
            ("включи станцию открытий", "discovery"),
            ("включи дискавери", "discovery"),
            ("включи радио исполнителя Dua Lipa", "artist:dua lipa"),
            ("включи радио артиста Zivert", "artist:zivert"),
            ("включи радио по песне Go Easy", "song:go easy"),
            ("включи радио из этой песни", "current"),
            ("сделай радио из этой песни", "current"),
            ("включи похожих исполнителей", "current_artist"),
            ("включи похожие группы", "current_artist"),
            ("включи рок радио", "genre:Rock"),
            ("включи радио в стиле джаз", "genre:Jazz"),
            ("включи станцию Energy", "station:energy"),
            ("включи радио Apple Music 1", "auto:apple music 1"),
            ("включи радио Dua Lipa", "auto:dua lipa"),
        ] {
            assert_eq!(
                parse(text, false),
                Some(("radio".into(), expected.into())),
                "{text}"
            );
        }
        // A song called "Радио" is still a song.
        assert_eq!(
            parse("включи песню Радио", false),
            Some(("play".into(), "радио".into()))
        );
    }
    #[test]
    fn charts_and_genres_are_recognised() {
        for (text, expected) in [
            ("включи чарты", ""),
            ("включи чарт", ""),
            ("включи топ 100", ""),
            ("включи хиты", ""),
            ("включи хит-парад", ""),
            ("включи чарт рока", "genre:Rock"),
            ("включи топ джаза", "genre:Jazz"),
            ("включи топ альбомов", "albums"),
            ("включи чарт плейлистов", "playlists"),
        ] {
            assert_eq!(
                parse(text, false),
                Some(("charts".into(), expected.into())),
                "{text}"
            );
        }
        for text in [
            "включи рок",
            "включи джаз",
            "включи классическую музыку",
            "включи хип-хоп",
            "включи музыку в стиле рок",
            "включи электронную музыку",
        ] {
            assert_eq!(
                parse(text, false).map(|(action, _)| action),
                Some("genre".into()),
                "{text}"
            );
        }
        // A song named after a genre stays a song.
        assert_eq!(
            parse("включи песню Рок", true),
            Some(("play".into(), "рок".into()))
        );
    }
    #[test]
    fn personal_and_library_shortcuts_are_recognised() {
        for (text, action) in [
            ("включи для меня", "for_you"),
            ("включи в моем вкусе", "for_you"),
            ("включи мои рекомендации", "for_you"),
            ("включи мои миксы", "for_you"),
            ("включи что я слушал", "recent"),
            ("недавно слушал", "recent"),
            ("включи мои плейлисты", "library_playlists"),
            ("включи мои альбомы", "library_albums"),
            ("включи мои исполнители", "library_artists"),
            ("включи мою музыку", "library"),
        ] {
            assert_eq!(
                parse(text, false).map(|(action, _)| action),
                Some(action.into()),
                "{text}"
            );
        }
        assert_eq!(
            parse("включи мой плейлист Дорога", false),
            Some(("library_playlist".into(), "дорога".into()))
        );
        assert_eq!(
            parse("включи плейлист Дорога из медиатеки", false),
            Some(("library_playlist".into(), "дорога".into()))
        );
        assert_eq!(
            parse("включи все песни Dua Lipa", false),
            Some(("artist_albums".into(), "dua lipa".into()))
        );
        assert_eq!(
            parse("включи дискографию Dua Lipa", false),
            Some(("artist_albums".into(), "dua lipa".into()))
        );
    }
    #[test]
    fn start_verbs_are_understood_in_any_form() {
        for text in [
            "включи песню Babydoll",
            "включай песню Babydoll",
            "включите песню Babydoll",
            "включить песню Babydoll",
            "включи-ка песню Babydoll",
            "поставь песню Babydoll",
            "поставьте песню Babydoll",
            "поставь-ка песню Babydoll",
            "вруби песню Babydoll",
            "врубай песню Babydoll",
            "запусти песню Babydoll",
            "запускай песню Babydoll",
            "сыграй песню Babydoll",
            "играй песню Babydoll",
            "слушай песню Babydoll",
            "послушаем песню Babydoll",
            "давай послушаем песню Babydoll",
            "хочу послушать песню Babydoll",
            "хотелось бы послушать песню Babydoll",
            "можно включить песню Babydoll",
            "можешь включить песню Babydoll",
            "не мог бы ты включить песню Babydoll",
            "будь добра включи песню Babydoll",
            "ну включи песню Babydoll",
            "так включи песню Babydoll",
            "включи мне пожалуйста песню Babydoll",
        ] {
            assert_eq!(
                parse(text, true),
                Some(("play".into(), "babydoll".into())),
                "{text}"
            );
        }
    }
    #[test]
    fn start_media_types_have_synonyms() {
        for (text, action, query) in [
            ("включи песенку Babydoll", "play", "babydoll"),
            ("включи тречок Babydoll", "play", "babydoll"),
            ("включи композицию Babydoll", "play", "babydoll"),
            (
                "включи пластинку Random Access Memories",
                "album",
                "random access memories",
            ),
            (
                "включи альбом Random Access Memories",
                "album",
                "random access memories",
            ),
            ("включи сборник Дорога", "playlist", "дорога"),
            ("включи плейлист Дорога", "playlist", "дорога"),
            ("включи артистку Zivert", "artist", "zivert"),
            ("включи певицу Zivert", "artist", "zivert"),
            ("включи группу Muse", "artist", "muse"),
            ("включи исполнителя Dua Lipa", "artist", "dua lipa"),
            ("включи трек Babydoll", "play", "babydoll"),
            ("поставь на плейлист Дорога", "playlist", "дорога"),
            ("запусти на радио", "radio", "personal"),
            ("включи на чарт", "charts", ""),
        ] {
            assert_eq!(
                parse(text, true),
                Some((action.into(), query.into())),
                "{text}"
            );
        }
    }
    #[test]
    fn implicit_desire_needs_a_music_topic() {
        for (text, action, query) in [
            ("хочу рок", "genre", "Rock"),
            ("хочу джаз", "genre", "Jazz"),
            ("давай рок", "genre", "Rock"),
            ("можно рок", "genre", "Rock"),
            ("хотелось бы джаз", "genre", "Jazz"),
            ("хочу мою станцию", "radio", "personal"),
            ("хочу радио", "radio", "personal"),
            ("хочу чарты", "charts", ""),
            ("хочу что-нибудь", "for_you", ""),
            ("давай что-нибудь", "for_you", ""),
            ("хочу песню Babydoll", "play", "babydoll"),
            ("хочу мои плейлисты", "library_playlists", ""),
            ("хочу мои любимые", "favorites", ""),
            ("хочу мою музыку", "library", ""),
        ] {
            assert_eq!(
                parse(text, true),
                Some((action.into(), query.into())),
                "{text}"
            );
        }
        for text in ["хочу свет", "давай свет", "можно погоду", "хочу громче"]
        {
            assert_eq!(parse(text, true), None, "{text}");
        }
    }
    #[test]
    fn trailing_verbs_and_desire_work() {
        for (text, action, query) in [
            ("радио хочу", "radio", "personal"),
            ("рок хочу", "genre", "Rock"),
            ("песню Babydoll хочу", "play", "babydoll"),
            ("альбом Random хочу", "album", "random"),
            ("мои плейлисты хочу", "library_playlists", ""),
            ("музыку включи", "library", ""),
            ("рок включи", "genre", "Rock"),
            ("песню Babydoll включи", "play", "babydoll"),
            ("рок послушаем", "genre", "Rock"),
            ("песню Babydoll включить", "play", "babydoll"),
            ("рок поставь", "genre", "Rock"),
            ("песню Babydoll сыграть", "play", "babydoll"),
            ("включи что я слушал", "recent", ""),
            ("что-нибудь давай", "for_you", ""),
        ] {
            assert_eq!(
                parse(text, true),
                Some((action.into(), query.into())),
                "{text}"
            );
        }
    }
    #[test]
    fn transport_synonyms_are_recognised() {
        for (text, action) in [
            ("продолжай", "resume"),
            ("продолжи музыку", "resume"),
            ("возобнови", "resume"),
            ("возобнови музыку", "resume"),
            ("сними с паузы", "resume"),
            ("поехали", "resume"),
            ("погнали", "resume"),
            ("играй дальше", "resume"),
            ("не останавливайся", "resume"),
            ("включи эту песню", "resume"),
            ("поставь этот трек", "resume"),
            ("повтори", "seek"),
            ("еще раз", "seek"),
            ("сначала", "seek"),
            ("с начала", "seek"),
            ("заново", "seek"),
            ("перемотай на начало", "seek"),
            ("стоп", "pause"),
            ("замолчи", "pause"),
            ("тишина", "pause"),
            ("умолкни", "pause"),
            ("выключи", "pause"),
            ("выключи музыку", "pause"),
            ("отключи музыку", "pause"),
            ("останови музыку", "pause"),
            ("хватит", "pause"),
            ("хватит играть", "pause"),
            ("поставь на паузу", "pause"),
            ("следующую", "next"),
            ("следующий трек", "next"),
            ("пропусти", "next"),
            ("пропусти эту", "next"),
            ("скип", "next"),
            ("дальше", "next"),
            ("переключи", "next"),
            ("смени песню", "next"),
            ("дай другую", "next"),
            ("не эту", "next"),
            ("назад", "previous"),
            ("предыдущую", "previous"),
            ("верни", "previous"),
            ("вернись", "previous"),
            ("перемотай назад", "previous"),
            ("что за песня", "announce_now"),
            ("кто поет", "announce_now"),
            ("назови трек", "announce_now"),
            ("что слушаем", "announce_now"),
            ("похожее", "similar"),
            ("в том же духе", "similar"),
            ("еще такое", "similar"),
            ("мне очень нравится", "like"),
            ("эта песня мне нравится", "like"),
            ("лайкни эту песню", "like"),
            ("эта песня классная", "like"),
            ("лайкни трек", "like"),
            ("в сердечко", "like"),
            ("добавь в любимые", "like"),
            ("мне не зашла", "dislike"),
            ("убери из любимых", "dislike"),
            ("больше не включай", "dislike"),
            ("больше не включай эту песню", "dislike"),
            ("фу", "dislike"),
        ] {
            assert_eq!(
                parse(text, true).map(|(action, _)| action),
                Some(action.into()),
                "{text}"
            );
        }
    }
    #[test]
    fn transport_needs_a_recent_track() {
        for text in [
            "продолжай",
            "стоп",
            "следующую",
            "назад",
            "что играет",
            "похожее",
            "мне нравится",
            "фу",
            "включи похожее",
            "включи повтори",
        ] {
            assert_eq!(parse(text, false), None, "{text}");
        }
    }
    #[test]
    fn native_requests_stay_native() {
        for text in [
            "мне нравится погода",
            "выключи свет",
            "останови таймер",
            "хочу свет",
            "давай свет",
            "хочу громче",
        ] {
            assert_eq!(parse(text, true), None, "{text}");
        }
        // "включи X" is claimed by the plugin, but the router still sends
        // native topics (light, timer) to Alice before any search.
        assert_eq!(
            parse("включи свет", true).map(|(action, _)| action),
            Some("auto".into())
        );
        assert_eq!(
            parse("поставь будильник на семь", true).map(|(action, _)| action),
            Some("auto".into())
        );
        // A song titled "Топор" is not a chart, "переключи на свет" is not
        // music, and "дай таймер" belongs to Alice.
        assert_eq!(
            parse("включи топор", true),
            Some(("auto".into(), "топор".into()))
        );
        assert_eq!(parse("переключи на свет", true), None);
        assert_eq!(parse("дай таймер", true), None);
        assert_eq!(parse("а рок", true), Some(("genre".into(), "Rock".into())));
        assert_eq!(
            parse("дай рок", true),
            Some(("genre".into(), "Rock".into()))
        );
        assert_eq!(
            parse("включи песню которую я слушал", true),
            Some(("recent".into(), String::new()))
        );
        assert_eq!(
            parse("включи что-нибудь другое", true),
            Some(("next".into(), String::new()))
        );
        assert_eq!(
            parse("включи эпл мьюзик", false),
            Some(("mode".into(), "apple".into()))
        );
        assert_eq!(
            parse("режим яндекс музыку", false),
            Some(("mode".into(), "native".into()))
        );
    }
    #[test]
    fn genre_and_chart_synonyms_are_recognised() {
        for (text, action, query) in [
            ("включи чарт", "charts", ""),
            ("включи чарты", "charts", ""),
            ("включи хит-парад", "charts", ""),
            ("включи тренды", "charts", ""),
            ("включи самые популярные песни", "charts", ""),
            ("включи лучшие песни", "charts", ""),
            ("включи хит парад", "charts", ""),
            ("включи чарт рока", "charts", "genre:Rock"),
            ("включи топ-100 рока", "charts", "genre:Rock"),
            ("включи чарт альбомов", "charts", "albums"),
            ("включи топ плейлистов", "charts", "playlists"),
            ("включи 100 лучших песен", "charts", ""),
            ("включи 10 хитов", "charts", ""),
            ("включи тяжёлую музыку", "genre", "Metal"),
            ("включи рэпчик", "genre", "Hip-Hop/Rap"),
            ("включи электронщину", "genre", "Electronic"),
            ("включи музыку из фильмов", "genre", "Soundtrack"),
            ("включи что-нибудь из рока", "genre", "Rock"),
            ("включи в стиле джаз", "genre", "Jazz"),
            ("включи направление рок", "genre", "Rock"),
            ("включи потяжелее", "genre", "Metal"),
            ("включи шансон", "genre", "шансон"),
            ("включи русский рок", "genre", "русский рок"),
            ("хочу шансон", "genre", "шансон"),
        ] {
            assert_eq!(
                parse(text, true),
                Some((action.into(), query.into())),
                "{text}"
            );
        }
    }
    #[test]
    fn polite_frames_with_commas_and_fillers_work() {
        for (text, action, query) in [
            ("Алиса, будь добра, включи рок", "genre", "Rock"),
            ("Алиса, ну что, включим рок?", "genre", "Rock"),
            ("Алиса, может, включим джаз", "genre", "Jazz"),
            ("включи, пожалуйста, рок", "genre", "Rock"),
            ("поставь нам рок", "genre", "Rock"),
            ("включи для нас джаз", "genre", "Jazz"),
            ("включи какой-нибудь рок", "genre", "Rock"),
            ("включи рок-музыку", "genre", "Rock"),
            ("поставь на радио", "radio", "personal"),
            ("переключи на мою волну", "radio", "personal"),
            ("запусти чарт рока", "charts", "genre:Rock"),
            ("давай в топ", "charts", ""),
            ("хочу в топ", "charts", ""),
            ("включи мою станцию в apple music", "radio", "personal"),
            ("поставь песню Babydoll на apple music", "play", "babydoll"),
            ("включи чарты в apple music", "charts", ""),
            ("включи рок станцию", "radio", "genre:Rock"),
            ("включи чарт по року", "charts", "genre:Rock"),
            ("включи рок на всю", "genre", "Rock"),
            ("включи песню Babydoll на полную", "play", "babydoll"),
        ] {
            assert_eq!(
                parse(text, true),
                Some((action.into(), query.into())),
                "{text}"
            );
        }
    }
    #[test]
    fn library_and_favorites_synonyms_are_recognised() {
        for (text, action, query) in [
            ("включи мою медиатеку", "library", ""),
            ("включи песни", "library", ""),
            ("включи треки", "library", ""),
            ("включи всё из медиатеки", "library", ""),
            ("включи мои сборники", "library_playlists", ""),
            ("включи плейлисты", "library_playlists", ""),
            ("включи мой плейлист", "library_playlists", ""),
            ("включи мои пластинки", "library_albums", ""),
            ("включи альбомы", "library_albums", ""),
            ("включи мои группы", "library_artists", ""),
            ("включи исполнители", "library_artists", ""),
            ("включи мой сборник Дорога", "library_playlist", "дорога"),
            ("включи полную дискографию Muse", "artist_albums", "muse"),
            ("включи все треки Muse", "artist_albums", "muse"),
            ("включи мои сердечки", "favorites", ""),
            ("запусти избранное", "favorites", ""),
            ("поставь понравившиеся песни", "favorites", ""),
            ("слушай любимые", "favorites", ""),
            ("включи мои закладки", "favorites", ""),
            ("включи сохраненные треки", "favorites", ""),
            ("включи то что я лайкал", "favorites", ""),
            ("включи мое любимое", "favorites", ""),
            ("включи самые любимые", "favorites", ""),
        ] {
            assert_eq!(
                parse(text, true),
                Some((action.into(), query.into())),
                "{text}"
            );
        }
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;
    use crate::{config::Config, player::View, volume::Volume};
    use serde_json::json;
    use tokio::sync::{mpsc, watch, RwLock};
    fn fixture(port: u16) -> (Voice, mpsc::Receiver<Job>) {
        let config:Config=serde_json::from_value(json!({"apple_app_token":"fixture","apple_user_token":"fixture","agent_token":"fixture","recognition_port":port})).unwrap();
        let (tx, rx) = mpsc::channel(8);
        let shared = Shared {
            view: Arc::new(RwLock::new(View::default())),
            volume: Volume::fixture(),
            config: Arc::new(config),
            native_music: Arc::new(RwLock::new("block".into())),
            tx,
            intent: watch::channel(0).0,
            speech: watch::channel(u64::MAX).0,
            duck: watch::channel(None).0,
            airplay_muted_until: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            system_muted_until: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            system_duck_until: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            station_hold: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            hold_now: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            bluetooth: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            native_pause_at: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            output: Arc::new(std::sync::Mutex::new(None)),
        };
        let voice = Voice {
            shared,
            routing: Arc::new(Mutex::new(Routing {
                requests: Requests::default(),
                last_text: String::new(),
                last_at: Instant::now(),
            })),
        };
        (voice, rx)
    }
    /// The plugin only answers music requests in "apple" mode.
    async fn set_mode(voice: &Voice, mode: &str) {
        voice.shared.view.write().await.mode = mode.into();
    }
    #[tokio::test]
    async fn music_cancels_native_dialog_before_dispatch() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (voice, mut rx) = fixture(port);
        // Claiming music is a mode job: in "native" mode the plugin stays silent.
        set_mode(&voice, "apple").await;
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut methods = vec![];
            for _ in 0..4 {
                let frame = wire::read_frame(&mut socket).await.unwrap();
                let remote = wire::get_bytes(&frame, 252).unwrap().unwrap();
                let request = wire::get_bytes(&remote, 8).unwrap().unwrap();
                methods.push(wire::get_number(&request, 1).unwrap().unwrap());
            }
            assert_eq!(methods, vec![1, 6, 14, 3]);
            assert!(rx.try_recv().is_err());
            rx
        });
        voice
            .accept(3, "включи песню Babydoll", Some("music-one"))
            .await;
        let mut rx = server.await.unwrap();
        let job = rx.try_recv().unwrap();
        assert_eq!(job.action, "play");
        assert_eq!(job.query, "babydoll");
        voice
            .accept(3, "включи песню Babydoll", Some("music-one"))
            .await;
        assert!(rx.try_recv().is_err());
    }
    #[tokio::test]
    async fn station_transport_is_not_claimed_before_receiver_is_ready() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (mut voice, mut rx) = fixture(listener.local_addr().unwrap().port());
        Arc::make_mut(&mut voice.shared.config).airplay_backend =
            crate::config::AirplayBackend::StationAirplay;
        voice.shared.view.write().await.state = "playing".into();
        for phrase in ["пауза", "следующий трек", "предыдущий трек"]
        {
            voice.accept(3, phrase, Some(phrase)).await;
        }
        assert!(rx.try_recv().is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn native_requests_do_not_cancel_dialog() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (voice, mut rx) = fixture(port);
        for (text, id) in [
            ("какая погода завтра", "weather-one"),
            ("поставь громче на два", "volume-one"),
        ] {
            voice.accept(3, text, Some(id)).await;
        }
        assert!(rx.try_recv().is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err()
        );
    }
}

#[cfg(test)]
mod lyrics_tests {
    use super::*;

    #[test]
    fn lyric_phrases_are_recognized_and_extracted() {
        for (text, expected) in [
            (
                "найди песню по словам I bless the rains down in Africa",
                "i bless the rains down in africa",
            ),
            (
                "включи песню, где поётся cause baby you are a firework",
                "cause baby you are a firework",
            ),
            (
                "что за песня со словами hello from the other side",
                "hello from the other side",
            ),
            (
                "включи по словам а я иду шагаю по москве",
                "а я иду шагаю по москве",
            ),
            ("найди песню со словами Белые розы", "белые розы"),
        ] {
            let (action, query) = parse(text, false).expect(text);
            assert_eq!(action, "lyrics", "{text}");
            assert_eq!(query, expected, "{text}");
        }
    }

    #[test]
    fn a_normal_music_request_is_not_a_lyric_search() {
        let (action, _) = parse("включи песню Часы", false).unwrap();
        assert_ne!(action, "lyrics");
        assert!(lyrics_command("включи песню Часы").is_none());
    }

    #[test]
    fn empty_lyric_phrase_is_ignored() {
        assert!(lyrics_command("найди по словам ").is_none());
        assert!(lyrics_command("включи песню по словам ").is_none());
    }

    #[test]
    fn plain_find_requests_let_the_service_decide() {
        for (text, expected) in [
            (
                "найди I bless the rains down in Africa",
                "i bless the rains down in africa",
            ),
            ("найди песню Africa", "africa"),
            (
                "что за песня hello from the other side",
                "hello from the other side",
            ),
            ("какая это песня Белые розы", "белые розы"),
            (
                "поищи cause baby you are a firework",
                "cause baby you are a firework",
            ),
        ] {
            let (action, query) = parse(text, false).expect(text);
            assert_eq!(action, "smart", "{text}");
            assert_eq!(query, expected, "{text}");
        }
        // Explicit lyric wording still wins over the generic finder.
        let (action, _) = parse("найди песню по словам hello from the other side", false).unwrap();
        assert_eq!(action, "lyrics");
        // A normal "включи песню …" stays on the play path; Apple decides there.
        let (action, _) = parse("включи песню Africa", false).unwrap();
        assert_eq!(action, "play");
    }
}
