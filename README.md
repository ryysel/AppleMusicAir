<div align="center">

![AppleMusicAir](docs/assets/banner.svg)

**Apple Music на Яндекс Станции — по голосу, прямо с колонки.**

[![Release](https://img.shields.io/github/v/release/theartemii/AppleMusicAir?color=9d7cff&label=release)](https://github.com/theartemii/AppleMusicAir/releases)
[![Tests](https://github.com/theartemii/AppleMusicAir/actions/workflows/tests.yml/badge.svg)](https://github.com/theartemii/AppleMusicAir/actions/workflows/tests.yml)
![Rust](https://img.shields.io/badge/Rust-native-303549)
![Luna](https://img.shields.io/badge/Luna-.yap-303549)
![Platform](https://img.shields.io/badge/Станция_Мини_2-root_·_ARMHF-303549)

[Скачать .yap](https://github.com/theartemii/AppleMusicAir/releases/latest) · [Установка](#установка) · [Команды](#команды) · [Авторизация](docs/AUTH.md)

</div>

## Что это

Неофициальный нативный плеер Apple Music для **Яндекс Станции Мини 2** с root,
Entware и Luna. Один процесс Rust: поиск в подписке, очередь, предзагрузка
следующего трека и продолжение рекомендациями.

Плагин не запускает отдельный сервер и не требует облачных посредников:
профиль Apple Music, очередь и настройки лежат на самой колонке.

| Возможность | Что происходит |
| --- | --- |
| Поиск по голосу | Песня, исполнитель, альбом, плейлист каталога или медиатека |
| Поиск по тексту | «Алиса, найди …» / «что за песня …» — строка из песни или название |
| Радио и станции | Личная станция, Discovery, радио по артисту, песне, жанру и станции |
| Чарты и жанры | Топ Apple Music, чарт жанра, топ альбомов и плейлистов |
| Для тебя | Подборки «Made for You», рекомендации и история прослушивания |
| Медиатека | Песни, альбомы, исполнители и свои плейлисты |
| Дискография | Все песни исполнителя по альбомам |
| Похожие песни | Рекомендации после окончания очереди |
| Короткие команды | «Алиса, дальше / назад / пауза / продолжи» |
| Название трека | «Алиса, что играет?» |
| Эквалайзер | Системный EQ Станции для Apple Music и AirPlay |
| Duck | Музыка тише, когда говорит Алиса или играет системный звук |
| Прямой звук | `audio_passthrough: true` отключает EQ, duck и гейны |
| AirPlay | Принимает AirPlay; при конфликте AirPlay имеет приоритет, телефон ставится на AVRCP-паузу |
| Bluetooth | A2DP-источник; Apple Music и AirPlay ставят телефон на паузу через AVRCP |
| Хранение | Аудиокэш в RAM, профиль и очередь отдельно от пакета |
| Зависимости | Проверка FFmpeg/aplay/Bluetooth; FFmpeg ставится через opkg, Luna — компаньоном по SSH |

## Установка

Нужны root и SSH или ADB. Luna и FFmpeg не нужно ставить вручную: компаньон
скачивает Luna runtime по SSH, включает `allow_plugin_binaries`/`lua.enabled`,
запускает API на `8099`, затем ставит `.yap` и FFmpeg через `opkg`.

Сам `.yap` не может установить Luna: плагин — это пакет, который исполняет
Luna. Поэтому bootstrap Luna находится в компаньоне, а не внутри плагина.

1. Скачайте пакет из [Releases](https://github.com/theartemii/AppleMusicAir/releases/latest):
   `applemusicair-luna-1.0.4-armv7.yap`.
2. Положите `.yap`, `client_id.bin`, `private_key.pem` рядом с компаньоном.
3. В компаньоне нажмите **«Установить / обновить»** — он поставит Luna, `.yap`
   и FFmpeg.
4. Нажмите **«Войти в Apple Music»**; токены заберутся из окна Apple Music и
   уйдут в `applemusicair-private`.

При обновлении профиль добавлять заново не нужно: очередь сохраняется и
восстанавливается на паузе. Для продолжения скажите «Алиса, продолжай».

Если интерфейс Luna недоступен, `.yap` можно загрузить через локальный API по
SSH-туннелю — см. [инструкцию установки](docs/INSTALLER.md).

**Уже пользуетесь Station-airplay?** На Мини 2 с часами можно оставить его единственным приёмником и подключить к нему AppleMusicAir. [Настройка внешнего режима и проверка переключений](docs/BLUETOOTH.md#мини-2-с-часами-использовать-station-airplay-вместо-встроенного-приёмника). По умолчанию используется встроенный приёмник.

### Компаньон для Windows

Для первичной настройки есть отдельная портативная программа
[AppleMusicAirCompanion.exe](companion/README.md): она ставит Luna runtime по
SSH, устанавливает `.yap` из папки рядом, загружает
`client_id.bin`/`private_key.pem`, открывает окно Apple Music и забирает
`apple_app_token`/`musicUserToken` из его запросов.

Это ARMHF-пакет для Мини 2; скопируйте [`config.example.json`](config.example.json)
(ALSA PCM `default`, `native_volume_max: 100`).

Подробнее: [Установка на Мини 2](docs/MINI2_INSTALL.md).

## Команды

| Скажите | Результат |
| --- | --- |
| «Алиса, включи песню …» | Поиск и воспроизведение песни |
| «Алиса, включи исполнителя …» | Песни исполнителя |
| «Алиса, включи альбом …» | Альбом по порядку |
| «Алиса, включи плейлист …» | Плейлист медиатеки или каталога |
| «Алиса, включи мою музыку» | Личная медиатека подписки |
| «Алиса, дальше» / «назад» | Следующая / предыдущая песня |
| «Алиса, пауза» / «продолжи» | Пауза / продолжение |
| «Алиса, что играет?» | Название и исполнитель |
| «Алиса, мне нравится» | Лайк в Apple Music |
| «Алиса, мне не нравится» | Дизлайк и следующий трек |
| «Алиса, включи любимые треки» | Плейлист «Любимые треки» |
| «Алиса, перемешай» | Случайный порядок |

Встроенные команды Алисы — свет, часы, будильники, таймеры, погода, звонки —
остаются у Алисы и не перехватываются.

## Настройка

Примеры: [`config.example.json`](config.example.json) — профиль для Мини 2.
Рабочий конфиг — `config.json` в `applemusicair-private/`.

Ключевые параметры:

```json
{
  "audio_passthrough": false,
  "equalizer_enabled": true,
  "system_duck_percent": 20,
  "quasar": { "native_music": "block" },
  "dependencies": { "check_on_start": true, "auto_install": false }
}
```

- `audio_passthrough: true` — звук без EQ, duck и гейнов;
- `equalizer_enabled` — системный EQ из `user_config.dat`;
- `system_duck_percent` — уровень музыки под ответом Алисы;
- `quasar.native_music` — `block`, `pause` или `allow`.

Подробнее: [режимы](docs/MODES.md), [громкость](docs/VOLUME.md),
[эквалайзер](docs/EQUALIZER.md), [прямой звук](docs/PASSTHROUGH.md),
[Bluetooth](docs/BLUETOOTH.md).

## Документация

- [Авторизация и профиль](docs/AUTH.md)
- [Установка через Luna API](docs/INSTALLER.md)
- [Установка на Мини 2](docs/MINI2_INSTALL.md)
- [Режимы и нативное воспроизведение](docs/MODES.md)
- [Каталог: чарты, жанры, радио, плейлисты](docs/BROWSE.md)
- [Громкость и AirPlay](docs/VOLUME.md)
- [Прямые голосовые команды](docs/DIRECT_VOICE.md)
- [Системные звуки и duck](docs/SYSTEM_EVENTS.md)
- [Bluetooth и AirPlay](docs/BLUETOOTH.md)
- [Поиск по тексту песни](docs/LYRICS_SEARCH.md)
- [Эквалайзер](docs/EQUALIZER.md)
- [Прямой звук](docs/PASSTHROUGH.md)
- [Проверка зависимостей](docs/DEPENDENCIES.md)
- [Компаньон для Windows](companion/README.md)

## Сборка

Нужны Rust, `cargo-zigbuild`/Zig и цель `armv7-unknown-linux-musleabihf`.

```sh
# Мини 2 (ARMHF)
bash rust/build.sh --zig

# Пакет .yap
cargo run --locked --manifest-path rust/Cargo.toml -p xtask -- package --target mini2
```

Готовый пакет и SHA256 появятся в `dist/`. Пакет содержит только бинарник,
`plugin.toml`, README, LICENSE и NOTICE — без профиля, токенов и ключей.

## Профиль и Widevine

`client_id.bin` и `private_key.pem` — данные Widevine-клиента, через который
Apple Music отдаёт лицензию на воспроизведение. Это не токены Яндекса и не
часть пакета: их получают из уже авторизованного клиента Apple Music.

Как устроен этот путь и откуда берутся файлы, разобрано в статье
[Picking the Widevine Locks](https://www.ismailzai.com/blog/picking-the-widevine-locks).

Если нужна инструкция под Windows, можно попросить Gemini помочь разобраться:
скажите, что изучаете, как работает Widevine и Apple Music, и попросите
пошагово объяснить статью и ваш случай. Готовые токены и ключи в репозиторий
не добавляйте.

Профиль хранится только на колонке с правами `700`/`600`.

## Лицензия и кредиты

**MIT** — см. [LICENSE](LICENSE). Сторонние компоненты сохраняют свои лицензии;
полный список — [CREDITS.md](CREDITS.md).
