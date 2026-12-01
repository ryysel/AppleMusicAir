//! Bluetooth audio through BlueALSA.
//!
//! The station plays whatever a paired phone sends over A2DP, and BlueALSA
//! exposes every PCM on the system bus. While one of them is `running` the
//! speaker belongs to the phone, so the queue waits instead of mixing with it —
//! the same way it does for AirPlay.
use crate::player::Shared;
use std::{
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

/// BlueALSA creates and drops PCMs on demand, so a slow poll is enough.
const POLL: Duration = Duration::from_millis(500);

/// After an AVRCP pause the PCM can stay `running` for a moment while the
/// phone tears the stream down. Ignore it briefly so the queue is not held
/// again immediately after the user asked for Apple Music.
static SUPPRESS_UNTIL: AtomicU64 = AtomicU64::new(0);

pub fn start(shared: Shared) {
    println!("bluetooth_watch=bluealsa");
    std::thread::Builder::new()
        .name("bluetooth".into())
        .spawn(move || {
            let mut last: Option<bool> = None;
            loop {
                let playing = playing();
                if last != Some(playing) {
                    last = Some(playing);
                    shared.bluetooth.store(playing, Ordering::Relaxed);
                    if playing {
                        // Do not wait for the next 250 ms player tick: drop the
                        // queued Apple blocks the moment the phone starts.
                        shared.hold_now.store(true, Ordering::Relaxed);
                    }
                    println!("bluetooth_audio={playing}");
                }
                std::thread::sleep(POLL);
            }
        })
        .ok();
}

/// Ask BlueZ's AVRCP player what the phone is doing. This is more dependable
/// than BlueALSA's transient PCM object, which may disappear while the phone
/// is still playing. `None` means this phone exposes no usable MediaPlayer1,
/// so the caller falls back to BlueALSA.
fn phone_status() -> Option<bool> {
    let devices = Command::new("bluetoothctl")
        .args(["devices", "Connected"])
        .output();
    let Ok(devices) = devices else {
        return None;
    };
    let text = String::from_utf8_lossy(&devices.stdout);
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() != Some("Device") {
            continue;
        }
        let Some(mac) = fields.next() else {
            continue;
        };
        if !mac.contains(':') {
            continue;
        }
        let path = format!(
            "/org/bluez/hci0/dev_{}/player0",
            mac.replace(':', "_")
        );
        let status = Command::new("dbus-send")
            .args([
                "--system",
                "--print-reply",
                "--dest=org.bluez",
                &path,
                "org.freedesktop.DBus.Properties.Get",
                "string:org.bluez.MediaPlayer1",
                "string:Status",
            ])
            .output();
        let Ok(status) = status else {
            continue;
        };
        let compact = String::from_utf8_lossy(&status.stdout)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if compact.contains("variant string \"playing\"") {
            return Some(true);
        }
        if compact.contains("variant string \"paused\"")
            || compact.contains("variant string \"stopped\"")
        {
            return Some(false);
        }
    }
    None
}

/// True when BlueALSA reports a PCM that is actually streaming.
fn playing() -> bool {
    if crate::player::mono_ms() < SUPPRESS_UNTIL.load(Ordering::Relaxed) {
        return false;
    }
    if let Some(playing) = phone_status() {
        return playing;
    }
    let output = Command::new("dbus-send")
        .args([
            "--system",
            "--print-reply",
            "--dest=org.bluealsa",
            "/org/bluealsa",
            "org.freedesktop.DBus.ObjectManager.GetManagedObjects",
        ])
        .output();
    let Ok(output) = output else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    parse(&String::from_utf8_lossy(&output.stdout))
}

/// Split the managed-objects dump into PCM objects and look for a running state.
/// BlueALSA versions differ: the station exposes a `Running` boolean, older
/// builds a `State` string. Support both.
pub fn parse(text: &str) -> bool {
    text.split("object path").skip(1).any(|block| {
        if !block.contains("org.bluealsa.PCM1") {
            return false;
        }
        // dbus-send aligns values with runs of spaces, so compare compacted
        // tokens instead of exact substrings like "variant boolean true".
        let compact = block.split_whitespace().collect::<Vec<_>>().join(" ");
        (compact.contains("string \"Running\"") && compact.contains("variant boolean true"))
            || compact.contains("variant string \"running\"")
    })
}

/// Ask every connected phone to pause through BlueZ's AVRCP MediaControl.
/// This is what stops a Bluetooth track when the user starts Apple Music, so
/// the two sources never share the same speaker.
pub async fn pause() -> bool {
    let devices = tokio::process::Command::new("bluetoothctl")
        .args(["devices", "Connected"])
        .output()
        .await;
    let Ok(devices) = devices else {
        return false;
    };
    let text = String::from_utf8_lossy(&devices.stdout);
    let mut paused = false;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() != Some("Device") {
            continue;
        }
        let Some(mac) = fields.next() else {
            continue;
        };
        if !mac.contains(':') {
            continue;
        }
        let path = format!("/org/bluez/hci0/dev_{}", mac.replace(':', "_"));
        let result = tokio::process::Command::new("dbus-send")
            .args([
                "--system",
                "--print-reply",
                "--dest=org.bluez",
                &path,
                "org.bluez.MediaControl1.Pause",
            ])
            .output()
            .await;
        let ok = result
            .map(|out| {
                out.status.success()
                    && String::from_utf8_lossy(&out.stdout).contains("method return")
            })
            .unwrap_or(false);
        if ok {
            println!("bluetooth_paused path={path}");
            paused = true;
        } else {
            // Some phones do not expose AVRCP pause through BlueZ. Dropping the
            // link is better than mixing two tracks; the phone can reconnect.
            let result = tokio::process::Command::new("dbus-send")
                .args([
                    "--system",
                    "--print-reply",
                    "--dest=org.bluez",
                    &path,
                    "org.bluez.Device1.Disconnect",
                ])
                .output()
                .await;
            let disconnected = result
                .map(|out| {
                    out.status.success()
                        && String::from_utf8_lossy(&out.stdout).contains("method return")
                })
                .unwrap_or(false);
            if disconnected {
                println!("bluetooth_disconnected path={path}");
                paused = true;
            }
        }
    }
    if paused {
        SUPPRESS_UNTIL.store(crate::player::mono_ms() + 500, Ordering::Relaxed);
    }
    paused
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: &str = r#"
   array [
      dict entry(
         object path "/org/bluealsa/hci0/dev_AA/pcm_1"
         array [
            dict entry(
               string "org.bluealsa.PCM1"
               array [
                  dict entry(
                     string "State"
                     array [
                        variant string "idle"
                     ]
                  )
               ]
            )
         ]
      )
   ]
"#;

    #[test]
    fn idle_bluealsa_is_not_playing() {
        assert!(!parse(IDLE));
        assert!(!parse(""));
        assert!(!parse("array [ ]"));
    }

    #[test]
    fn a_running_pcm_means_the_phone_owns_the_speaker() {
        let running = IDLE.replace("variant string \"idle\"", "variant string \"running\"");
        assert!(parse(&running));
    }

    #[test]
    fn the_station_boolean_running_property_is_understood() {
        let running = IDLE
            .replace(
                "string \"State\"\n                     array [\n                        variant string \"idle\"\n                     ]",
                "string \"Running\"\n                     array [\n                        variant boolean true\n                     ]",
            );
        assert!(parse(&running), "{running}");
    }

    #[test]
    fn other_running_objects_do_not_count() {
        let other = IDLE.replace("org.bluealsa.PCM1", "org.bluealsa.Device1");
        assert!(!parse(&other));
    }
}
