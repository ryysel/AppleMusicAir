# Bluetooth и AirPlay

AppleMusicAir умеет принимать звук с телефона по Bluetooth (A2DP) и по AirPlay.
В один момент колонку озвучивает только один внешний источник; конфликты
решаются через AVRCP.

## Кто получает колонку

| Событие | Результат |
| --- | --- |
| AirPlay подключается, пока играет Bluetooth | телефон получает AVRCP Pause, AirPlay играет |
| Bluetooth возобновляется при активном AirPlay | AirPlay имеет приоритет, телефон снова ставится на паузу |
| Начинается Apple Music | телефон получает AVRCP Pause, играет очередь |
| Bluetooth играет, Apple Music ставится на паузу | телефон продолжает играть |
| Телефон не поддерживает AVRCP Pause | плагин отключает устройство, чтобы не было микса |

AirPlay-отправитель сам управляет своими «дальше/назад»; колонка получает уже
готовый PCM и не может переключить приложение на телефоне.

## Как определяется Bluetooth

1. AVRCP-статус подключённого телефона:
   `org.bluez.MediaPlayer1.Status = playing`.
2. Если телефон не отдаёт `MediaPlayer1`, используется BlueALSA:
   `org.bluealsa.PCM1` + `Running=true` (старые сборки — `State: "running"`).

Опрос идёт каждые **0.5 с**. При старте потока сразу ставится `hold_now`, поэтому
очередь Apple замирает, не дожидаясь следующего тика.

## Журнал

| Строка | Значение |
| --- | --- |
| `bluetooth_audio=true/false` | телефон начал/закончил играть |
| `bluetooth_paused path=…` | отправлен AVRCP Pause |
| `bluetooth_disconnected path=…` | fallback, если Pause не поддержан |
| `airplay_takeover=bluetooth_paused` | AirPlay забрал колонку у Bluetooth |
| `hold_begin reason=Bluetooth` | очередь Apple поставлена на паузу |
| `hold_end reason=Bluetooth` | Bluetooth закончил, очередь вернулась |

## Сопряжение

1. «Алиса, включи Bluetooth».
2. На телефоне выбрать **«Станция Мини new»** или **Yandex.Mini2**.
3. Проверить состояние:

```sh
bluetoothctl show | grep -E 'Powered|Discoverable|Pairable'
```

Должно быть `Powered: yes`, `Discoverable: yes`, `Pairable: yes`.

### Почему `maind --cli` опасен

`maind --cli` — не пульт, а второй процесс Quasar SDK. Его
`BluetoothCapability` при старте выставляет `discoverable: 0, connectable: 0`.
Поэтому плагин не запускает CLI, пока контроллер **discoverable**:
`pause_native` и `cancel_conversation` пропускаются с
`native_pause_skipped=bluetooth`. `Pairable: yes` сам по себе CLI не блокирует —
иначе после сопряжения перестала бы останавливаться нативная музыка Яндекса.

## Громкость

Громкость Bluetooth задаёт телефон; AirPlay-громкость связана с физической
громкостью колонки. Плагин не меняет уровень Bluetooth-потока.
