# Эквалайзер Станции

AppleMusicAir применяет системный пятиполосный эквалайзер Станции из
`/data/quasar/data/user_config.dat` к Apple Music и AirPlay. Отдельный эквалайзер
не создаётся: используются те же полосы, что в приложении «Дом с Алисой».

## Настройка

```json
{
  "equalizer_enabled": true,
  "equalizer_config": "/data/quasar/data/user_config.dat",
  "equalizer_preamp_db": null
}
```

| Поле | Значение |
| --- | --- |
| `equalizer_enabled` | включить обработку |
| `equalizer_config` | путь к `user_config.dat` |
| `equalizer_preamp_db` | ручной preamp; `null` — автоматический |

При `audio_passthrough: true` эквалайзер не применяется.

## Как считается preamp

Автоматический preamp компенсирует максимальный подъём полос, чтобы усиление
не клиппировало:

```
preamp = -max(gain)
```

Например, при подъёме +10.5 дБ на 60 Гц preamp будет −10.5 дБ. Значение можно
переопределить через `equalizer_preamp_db`.

## Формат полос

```json
{
  "equalizer": {
    "bands": [
      {"freq": 60,  "gain": 6.3, "width": 90},
      {"freq": 230, "gain": 0,   "width": 120}
    ]
  }
}
```

Полосы читаются из `device_config.equalizer`; частота в Гц, усиление в дБ,
ширина в Гц. Поддерживаются пять полос.

## Ограничения

- Если файл отсутствует или повреждён, EQ считается выключенным.
- Изменения `user_config.dat` подхватываются при следующем запуске трека/сервиса.
- При `audio_passthrough: true` обработка отключена полностью.
