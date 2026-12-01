# Установка на Станцию Мини 2

Инструкция для Станции Мини 2 с root, SSH и Luna, поддерживающей локальные
binary-service `.yap`. У Мини 2 64-битное ядро и 32-битный ARMHF userspace,
поэтому используется пакет `*-armv7.yap`.

Аппаратная основа и вход в root описаны в
[документации Станции Мини 2](https://hackalice.me/devices/station-mini2/).
Инструкция предполагает, что SSH/root и Luna уже доступны.

## 1. Сборка

Команды рассчитаны на Linux или WSL2 с Ubuntu. Установите Rust stable, Zig и
цель ARMHF:

```sh
rustup target add armv7-unknown-linux-musleabihf
cargo install cargo-zigbuild --locked --version 0.24.0
```

Соберите бинарник и пакет:

```sh
bash rust/build.sh --zig
cargo run --locked --manifest-path rust/Cargo.toml -p xtask -- package --target mini2
```

Результат — `dist/applemusicair-luna-1.0.3-armv7.yap` и `.sha256`.
Сборщик проверяет, что это 32-битный little-endian ARM ELF с hard-float ABI,
и выбирает манифест Luna для моделей Мини 2.

Если сборка идёт в GitHub Actions, скачайте артефакт `applemusicair-luna`.

## 2. Проверка колонки

Убедитесь, что:

- Luna запущена;
- `allow_plugin_binaries = true`;
- в Entware установлен ARMHF-вариант FFmpeg: `/opt/bin/ffmpeg`;
- системный `/usr/bin/aplay` доступен;
- ALSA PCM `default` открывается.

Проверка звука:

```sh
/opt/bin/ffmpeg -version | head -1
/usr/bin/aplay -L | head -20
```

Если `default` не открывается, исправьте `pcm` в `config.json` на доступный
общий вывод.

## 3. Профиль

Скопируйте [`config.example.json`](../config.example.json) в
`applemusicair-private/config.json` и заполните профиль по
[инструкции авторизации](AUTH.md).

Особенности Мини 2:

- `pcm` — `default`;
- `native_volume_file` — `/data/quasar/data/last_vendor_volume`;
- `native_volume_max` — максимальное наблюдаемое значение, обычно `100`;
- `audio_volume_limit` — не выше `1.0`.

## 4. Установка пакета

1. Откройте Luna → **«Установка .yap»**.
2. Загрузите `applemusicair-luna-1.0.3-armv7.yap`.
3. Включите сервис `applemusicair`.
4. Проверьте зависимости:

```sh
applemusicair --private /data/yam/var/luna/data/applemusicair-private --check-deps
```

5. Проверьте статус:

```sh
curl -s -H 'X-Luna-Local: 1' \
  http://127.0.0.1:8099/api/plugins | tr ',' '\n' | grep -E 'version|running'
```

## 5. Первый запуск

Скажите:

- «Алиса, включи песню …»;
- «Алиса, что играет?»;
- «Алиса, дальше».

Если ответа нет, проверьте журнал:

```sh
tail -30 /data/yam/var/luna/data/plugins/plugin-state/applemusicair/runtime.log
```

Профиль, очередь и кэш не входят в `.yap`; при обновлении они сохраняются.
