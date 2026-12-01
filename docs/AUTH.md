# Личный профиль Apple Music

AppleMusicAir не содержит аккаунтов, токенов и ключей. Для работы нужен
собственный профиль с действующей подпиской Apple Music.

## Состав профиля

```text
applemusicair-private/
├── config.json
├── client_id.bin
└── private_key.pem
```

`config.json` создаётся из [`config.example.json`](../config.example.json).
`client_id.bin` и `private_key.pem` — данные уже авторизованного клиента
воспроизведения. Плееру не нужны токены Яндекса или идентификатор колонки.

`client_id.bin` и `private_key.pem` относятся к Widevine-клиенту Apple Music.
Как устроен этот путь, разобрано в статье
[Picking the Widevine Locks](https://www.ismailzai.com/blog/picking-the-widevine-locks).
Если нужна инструкция под Windows, можно попросить Gemini помочь разобраться:
скажите, что изучаете, как работает Widevine и Apple Music, и попросите
пошагово объяснить статью и ваш случай. Не добавляйте готовые ключи в
репозиторий.

## Заполнение config.json

| Поле | Значение |
| --- | --- |
| `apple_app_token` | авторизованный app/developer token Apple Music |
| `apple_user_token` | пользовательский токен владельца подписки |
| `agent_token` | случайная строка для локального API, например `openssl rand -hex 32` |
| `client_id.bin`, `private_key.pem` | файлы разрешённого клиента Apple Music |

`agent_token` не публикуется: по нему локальный API принимает команды.

## Передача на колонку

До включения сервиса в Luna передайте три файла по SSH. Замените IP и порт
на адрес своей колонки:

```sh
mkdir -p applemusicair-private
cp config.json client_id.bin private_key.pem applemusicair-private/

ssh -p 2222 root@IP_КОЛОНКИ \
  'umask 077; mkdir -p /data/yam/var/luna/data/applemusicair-private; chmod 700 /data/yam/var/luna/data/applemusicair-private'

scp -O -P 2222 applemusicair-private/config.json \
  root@IP_КОЛОНКИ:/data/yam/var/luna/data/applemusicair-private/
scp -O -P 2222 applemusicair-private/client_id.bin \
  root@IP_КОЛОНКИ:/data/yam/var/luna/data/applemusicair-private/
scp -O -P 2222 applemusicair-private/private_key.pem \
  root@IP_КОЛОНКИ:/data/yam/var/luna/data/applemusicair-private/

ssh -p 2222 root@IP_КОЛОНКИ \
  'chmod 600 /data/yam/var/luna/data/applemusicair-private/*'
```

Если Luna использует другой data-dir, положите `applemusicair-private`
рядом с каталогом `plugins/`.

## Обновления

Профиль лежит вне `.yap` и при обновлении пакета не удаляется. Очередь
сохраняется в `queue.json` в той же папке; после перезапуска она
восстанавливается на паузе.
