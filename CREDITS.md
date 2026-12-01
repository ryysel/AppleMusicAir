# Благодарности

Короткий список. Полные тексты лицензий сторонних компонентов лежат в
`third_party/` и в их собственных репозиториях.

## Идея и протоколы

- **awtainq/Alice-apple-music** — оригинальный проект для Станции Миди; взята
  только идея, исходный код не копировался:
  https://github.com/awtainq/Alice-apple-music
- **AlexxIT/YandexStation** — протокол `audio_play` (MIT):
  https://github.com/AlexxIT/YandexStation
- **Music Assistant** — протокол Apple Music (Apache-2.0):
  https://github.com/music-assistant/server
- **Marker284/yandex-station-extended** — прямой голосовой IPC (CC-BY-4.0):
  https://github.com/Marker284/yandex-station-extended
- **rison1337/Alisa-ChatGPT-voice-assistant**, **v3rt3p/quasar-protos** —
  документация vocalize/protobuf; код не копировался.

## Runtime и установка

- **Luna** — runtime и API (MIT): https://github.com/nyakokitsu/luna
- **YAM** — установщик пакетов: https://github.com/nyakokitsu/yam
- **Entware** — пакеты для `/opt`: https://entware.net/
- **Quasar / Alice** — штатное ПО прошивки Яндекса.

## Библиотеки

- **shairplay-rust** — AirPlay/RAOP, Fabian Schmieder
  (LGPL-3.0-or-later): https://github.com/metaneutrons/shairplay-rust
- **widevine-rs** — Widevine, ThetaDev (GPL-3.0):
  https://codeberg.org/ThetaDev/widevine-rs
- **FFmpeg** — AAC и подготовка аудио (LGPL/GPL, ставится отдельно):
  https://ffmpeg.org/
- **Rust-крейты** — `tokio`, `axum`, `reqwest`, `serde`, `rsa`, `regex` и
  другие; версии и лицензии закреплены в `rust/Cargo.lock`.

## Компаньон

- **Electron** (MIT), **Chromium** (BSD-3-Clause), **Node.js** (MIT),
  **ssh2** (MIT), **libssh2** (BSD-3-Clause), **electron-builder** (MIT).

## Лицензия

**AppleMusicAir — MIT.** Сторонние компоненты остаются под своими лицензиями:
`widevine` — GPL-3.0, `shairplay` — LGPL-3.0-or-later, Music Assistant —
Apache-2.0, YandexStation — MIT, YSE — CC-BY-4.0. См. `LICENSE`.
