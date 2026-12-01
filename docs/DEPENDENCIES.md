# Проверка зависимостей

AppleMusicAir проверяет окружение при старте и умеет устанавливать недостающий
FFmpeg из Entware. Luna — не зависимость плагина, а его runtime: `.yap`
исполняется внутри Luna, поэтому установить Luna из самого плагина невозможно.
Luna и FFmpeg ставит компаньон по SSH до установки `.yap`. Остальные компоненты
входят в прошивку Станции и не заменяются.

## Что проверяется

| Компонент | Обязателен | Можно установить |
| --- | --- | --- |
| `/opt/bin/ffmpeg` | да | да, `opkg install --force-reinstall ffmpeg` |
| `/usr/bin/aplay` | да | нет, это прошивка |
| `/usr/bin/dbus-send` | для Bluetooth | нет |
| `/usr/bin/bluetoothctl` | для Bluetooth | нет |
| `/usr/bin/bluealsa`, `bluealsa-aplay` | для Bluetooth | нет |
| `/system/vendor/quasar/maind` | для управления станцией | нет |
| `/opt/bin/opkg` | для автоустановки | нет |
| Luna API `:8099` | до запуска `.yap` | да, компаньон по SSH |

## Настройка

```json
"dependencies": {
  "check_on_start": true,
  "auto_install": true
}
```

- `check_on_start` — писать в журнал отсутствующие компоненты при запуске;
- `auto_install` — при отсутствии или нерабочем FFmpeg выполнить `opkg update` и
  `opkg install --force-reinstall ffmpeg libffmpeg libopus shine libx264 zlib libbz2 libmbedtls`.

Автоустановка включена по умолчанию. `--force-reinstall` нужен, потому что
база `opkg` может считать пакет установленным после ручного удаления бинарника
или его библиотек. Проверка запускает `ffmpeg -version`, а не только смотрит
наличие файла.

## Проверка вручную

```sh
applemusicair --private /data/yam/var/luna/data/applemusicair-private --check-deps
```

Пример вывода:

```
ffmpeg: ok (required, /opt/bin/ffmpeg)
aplay: ok (required, /usr/bin/aplay)
dbus-send: ok (optional, /usr/bin/dbus-send)
```

## Установка недостающего

```sh
applemusicair --private /data/yam/var/luna/data/applemusicair-private --install-deps
```

Команда устанавливает только FFmpeg. Luna ставится компаньоном до установки
`.yap`, потому что без неё плагин не запускается. Если после установки
обязательный компонент всё ещё отсутствует, процесс завершается с ошибкой —
молча работать без звука он не будет.

## Через локальный API

```sh
# отчёт
curl -s -X POST -H "Authorization: Bearer $AGENT_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"action":"deps"}' http://127.0.0.1:8098/api

# установить FFmpeg, если его нет
curl -s -X POST -H "Authorization: Bearer $AGENT_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"action":"install_deps"}' http://127.0.0.1:8098/api
```

Ответ содержит `dependencies.checks[]` с полями `name`, `path`, `required`,
`ok`, `installable`.

## Журнал

| Строка | Значение |
| --- | --- |
| `dependency_missing name=… path=…` | Компонент не найден |
| `dependency_auto_install=off` | Автоустановка выключена |
| `dependencies_install package=ffmpeg` | Запущена установка FFmpeg |
| `dependency_still_missing …` | После установки компонент не появился |
