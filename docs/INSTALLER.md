# Установка .yap

Нужна рутованная **Станция Мини 2** с ARMHF userspace, Entware с
`/opt/bin/ffmpeg` и Luna, поддерживающая локальные binary-service `.yap`.
В настройках Luna должно быть разрешено `allow_plugin_binaries = true`.

Пакет один: `applemusicair-luna-1.0.3-armv7.yap`.

## Через интерфейс Luna

1. Скачайте `.yap` и `.sha256` из
   [Releases](https://github.com/theartemii/AppleMusicAir/releases/latest).
2. Откройте раздел **«Установка .yap»** и выберите пакет.
3. Загрузите его кнопкой **POST /api/plugins**.
4. Для первой установки подготовьте [личный профиль](AUTH.md).
5. Включите сервис `applemusicair` через **service/enable**.
6. Проверьте зависимости:

```sh
applemusicair --private /data/yam/var/luna/data/applemusicair-private --check-deps
```

Пакет содержит ARMHF-бинарник, манифест Luna, README, LICENSE и NOTICE.
Профиль, очередь и кэш хранятся отдельно и при обновлении не теряются.

## Через локальный API Luna

Если веб-интерфейс отключён, откройте SSH-туннель к API Luna:

```sh
ssh -p 2222 -N -L 18098:127.0.0.1:8099 root@IP_КОЛОНКИ
```

В другом терминале загрузите пакет:

```sh
curl --fail-with-body -F 'package=@applemusicair-luna-1.0.3-armv7.yap' \
  http://127.0.0.1:18098/api/plugins
```

После добавления профиля включите сервис:

```sh
curl --fail-with-body -X POST -H 'Content-Type: application/json' -d '{}' \
  http://127.0.0.1:18098/api/plugins/applemusicair/service/enable
```

## Управление сервисом

```sh
# остановить
curl -X POST -H 'Content-Type: application/json' -d '{}' \
  http://127.0.0.1:18098/api/plugins/applemusicair/stop

# выключить автозапуск
curl -X POST -H 'Content-Type: application/json' -d '{}' \
  http://127.0.0.1:18098/api/plugins/applemusicair/service/disable

# включить автозапуск
curl -X POST -H 'Content-Type: application/json' -d '{}' \
  http://127.0.0.1:18098/api/plugins/applemusicair/service/enable
```

API самого плеера слушает только `127.0.0.1:8098`. Наружу его открывать
не нужно.
