# AppleMusicAir

Нативный ARMHF-плеер Apple Music для Яндекс Станции Мини 2 под управлением Luna.

## Что внутри

- `applemusicair` — один Rust-процесс: голосовой канал `aliced`, очередь,
  Apple Music API, AirPlay, Bluetooth и общий ALSA-сток;
- `plugin.mini2.toml` — манифест Luna для Мини 2;
- `xtask` — сборка воспроизводимого `.yap` и source-архива.

## Установка

Пакет `.yap` устанавливается через Luna. Профиль Apple Music и
`config.json` лежат отдельно, в `applemusicair-private/`, и в пакет не входят.

## Конфигурация

Скопируйте `config.example.json` в `applemusicair-private/config.json` и
заполните:

- `apple_app_token`, `apple_user_token` — профиль Apple Music;
- `agent_token` — случайный локальный токен API;
- `luna_url` — локальный API Luna.

Подробнее — в [README проекта](../README.md) и `docs/`.

## Сборка

```sh
bash build.sh --zig
cargo run --locked --manifest-path Cargo.toml -p xtask -- package --target mini2
```

## Лицензия

MIT. См. `LICENSE` и `../CREDITS.md`. Сторонние библиотеки сохраняют свои
лицензии.
