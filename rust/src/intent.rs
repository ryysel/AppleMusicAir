//! Who owns a recognized phrase.
//!
//! Alice stays the default assistant. The plugin may only take a phrase when it
//! is clearly about Apple Music (or about the plugin itself); everything else —
//! clocks, alarms, timers, weather, volume, Bluetooth, the Yandex smart home —
//! belongs to Quasar and must reach Alice untouched.
//!
//! The important case is `включи часы`: `voice::parse` sees the generic
//! `включи …` prefix and turns it into an Apple Music search, so Alice never gets
//! a chance to show the clock. The router runs before dispatch and gives the
//! station priority for its own nouns, while an explicit media noun
//! (`включи песню Часы`) still wins for music.

use crate::voice::clean;

/// Words that make a phrase a music request even if it also contains a station
/// noun. `включи песню Часы` is music; `включи часы` is the clock.
const MEDIA_STEMS: &[&str] = &[
    "песн",
    "трек",
    "композиц",
    "альбом",
    "плейлист",
    "исполнител",
    "артист",
    "групп",
    "сборник",
    "радио",
    "станц",
    "чарт",
    "жанр",
    "медиатек",
    "любим",
    "дискограф",
    "подборк",
    "микс",
    "волн",
    "хит",
    "топ",
    "саундтрек",
    "клип",
    "концерт",
    "новинк",
    "музык",
    "apple music",
    "эпл мьюзик",
    "эпл мюзик",
    "spotify",
    "спотифай",
];

/// Quasar's own nouns. They are checked only when there is no media noun.
const STATION_STEMS: &[&str] = &[
    // Clock and display
    "час",
    "врем",
    "экран",
    "дисплей",
    "подсветк",
    "яркост",
    // Alarms, timers, reminders
    "будильник",
    "таймер",
    "напоминан",
    "напомн",
    "секундомер",
    // Weather and simple questions
    "погод",
    "прогноз",
    "температур",
    "дожд",
    "снег",
    "ветер",
    "влажност",
    "новост",
    "пробк",
    // Volume
    "громкост",
    "громче",
    "тише",
    "погромче",
    "потише",
    "звук",
    "прибавь",
    "убавь",
    // Bluetooth and microphone
    "блютуз",
    "bluetooth",
    "блюпуп",
    "микрофон",
    // Yandex smart home
    "свет",
    "ламп",
    "люстр",
    "розет",
    "выключател",
    "кондиционер",
    "обогревател",
    "вентилятор",
    "пылесос",
    "штор",
    "жалюзи",
    "замок",
    "двер",
    "чайник",
    "увлажнител",
    "очистител",
    "бризер",
    "котел",
    "котёл",
    "сценар",
    "тёплый пол",
    "теплый пол",
    "утюг",
    "кофевар",
    "кофемашин",
    // Media devices and non-music playback
    "телевизор",
    "телевик",
    "проектор",
    "колонк",
    "youtube",
    "ютуб",
    "кино",
    "фильм",
    "сериал",
    "мультик",
    "видео",
    "подкаст",
    "аудиокниг",
    "сказк",
    "игр",
    // Alice's own settings
    "шепот",
    "шёпот",
    "анонсир",
    "кроссфейд",
    "звук активации",
    "алис",
    "режим",
];

/// Multi-word station settings that cannot be matched word by word.
const STATION_PHRASES: &[&str] = &[
    "без лишних слов",
    "взрослый голос",
    "детский голос",
    "понимать детей",
    "тёплый пол",
    "теплый пол",
];

/// Exact phrases that are always Alice's when the plugin has no music action.
const STATION_EXACT: &[&str] = &[
    "стоп",
    "пауза",
    "хватит",
    "продолжи",
    "продолжай",
    "дальше",
    "назад",
    "отмена",
    "отбой",
    "выключись",
    "не надо",
    "что ты умеешь",
    "помощь",
    "который час",
    "сколько времени",
    "разбуди",
    "напомни",
];

fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect()
}

fn has_media_noun(text: &str) -> bool {
    let words = words(text);
    MEDIA_STEMS
        .iter()
        .any(|stem| words.iter().any(|word| word.starts_with(stem)))
}

fn has_station_noun(text: &str) -> bool {
    let words = words(text);
    STATION_PHRASES.iter().any(|phrase| text.contains(phrase))
        || STATION_STEMS
            .iter()
            .any(|stem| words.iter().any(|word| word.starts_with(stem)))
        || words.iter().any(|word| *word == "тв")
}

/// Actions that are unambiguously the plugin's, even without a media noun.
/// A generic `play`/`auto` search may still lose to a station noun, which is
/// exactly the `включи часы` case.
const PLUGIN_ACTIONS: &[&str] = &[
    "pause",
    "stop",
    "next",
    "previous",
    "resume",
    "like",
    "dislike",
    "seek",
    "announce_now",
    "similar",
    "shuffle",
    "mode",
    "lyrics",
];

/// True when the phrase belongs to Quasar/Alice rather than to the plugin.
///
/// `action` is the music action `voice::parse` produced for the same phrase, if
/// any. Transport and ratings stay with the plugin; a generic search yields to a
/// station noun, which is exactly the `включи часы` case.
pub fn station_intent(text: &str, action: Option<&str>) -> bool {
    let text = clean(text);
    if text.is_empty() || text == "алиса" {
        return false;
    }
    // "включи песню Часы" is music even though it contains "часы".
    if has_media_noun(&text) {
        return false;
    }
    // A concrete transport/rating action (pause/next/like/…) is ours.
    if action.is_some_and(|action| PLUGIN_ACTIONS.contains(&action)) {
        return false;
    }
    if STATION_EXACT.contains(&text.as_str()) {
        return true;
    }
    has_station_noun(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station(text: &str) -> bool {
        station_intent(text, Some("auto"))
    }

    #[test]
    fn clock_and_display_go_to_alice() {
        for phrase in [
            "включи часы",
            "выключи часы",
            "покажи часы",
            "скрой часы",
            "убери часы",
            "включи экран",
            "выключи экран",
            "включи подсветку",
            "сделай яркость больше",
            "который час",
            "сколько времени",
        ] {
            assert!(station(phrase), "{phrase}");
        }
    }

    #[test]
    fn alarms_timers_weather_and_volume_go_to_alice() {
        for phrase in [
            "поставь будильник на семь",
            "выключи будильник",
            "поставь таймер на десять минут",
            "останови таймер",
            "напомни позвонить маме",
            "какая погода завтра",
            "включи прогноз",
            "сделай громче",
            "потише на два",
            "включи блютуз",
            "выключи микрофон",
        ] {
            assert!(station(phrase), "{phrase}");
        }
    }

    #[test]
    fn smart_home_and_tv_go_to_alice() {
        for phrase in [
            "включи свет",
            "выключи свет в спальне",
            "включи лампу на кухне",
            "включи розетку",
            "включи кондиционер",
            "включи телевизор",
            "включи фильм",
            "включи ютуб",
            "включи сценарий доброе утро",
        ] {
            assert!(station(phrase), "{phrase}");
        }
    }

    #[test]
    fn alice_settings_and_transport_go_to_alice() {
        for phrase in [
            "без лишних слов",
            "ответь шепотом",
            "включи кроссфейд",
            "стоп",
            "пауза",
            "продолжи",
            "дальше",
            "назад",
            "отмена",
            "что ты умеешь",
        ] {
            // `pause`/`next`/`resume` with an empty action are still Alice's.
            assert!(station_intent(phrase, None), "{phrase}");
        }
    }

    #[test]
    fn music_with_a_media_noun_stays_with_the_plugin() {
        for phrase in [
            "включи песню Часы",
            "включи песню про часы",
            "включи альбом Часы",
            "включи плейлист Свет",
            "включи исполнителя Свет",
            "включи группу Часы",
            "включи музыку",
            "включи мою музыку",
            "включи радио",
            "включи любимые треки",
            "включи чарт рока",
            "включи новинки",
        ] {
            assert!(!station(phrase), "{phrase}");
        }
    }

    #[test]
    fn concrete_music_actions_never_yield_to_station_nouns() {
        for (phrase, action) in [
            ("включи песню Часы", "play"),
            ("стоп", "pause"),
            ("пауза", "pause"),
            ("продолжи", "resume"),
            ("дальше", "next"),
            ("мне нравится", "like"),
            ("перемешай", "shuffle"),
        ] {
            assert!(!station_intent(phrase, Some(action)), "{phrase}/{action}");
        }
    }

    #[test]
    fn clock_with_a_generic_play_action_still_goes_to_alice() {
        // The parser may call "включи часы" a generic `play`; the station noun
        // must still win over the music search.
        assert!(station_intent("включи часы", Some("play")));
        assert!(station_intent("включи свет", Some("play")));
        assert!(!station_intent("включи песню Часы", Some("play")));
    }

    #[test]
    fn generic_search_without_station_nouns_stays_with_the_plugin() {
        for phrase in [
            "включи слона",
            "включи go easy",
            "включи что-нибудь",
            "поставь dua lipa",
        ] {
            assert!(!station(phrase), "{phrase}");
        }
    }

    #[test]
    fn empty_and_noise_are_not_claimed() {
        for phrase in ["", "алиса", "привет", "как дела"] {
            assert!(!station(phrase), "{phrase}");
        }
    }
}
