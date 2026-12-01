//! Physical buttons of the station.
//!
//! The panel is a single multi-function key: the firmware reads its presses
//! (short, long, double) and publishes what the user meant as
//! `playback_toggle_play_pause`, `playback_next` or `playback_prev` directives
//! from `PlaybackControlCapability`. Our own "Player Pause" from the station CLI
//! looks different (`playback_pause.Keyboard`), so the two can be told apart —
//! which is exactly what the earlier keyboard-based attempt got wrong.
use crate::player::{Job, Shared};
use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LOG: &str = "/data/quasar/daemons_logs/maind.log";
/// The firmware emits the same press as two directives; treat them as one.
const DEBOUNCE: Duration = Duration::from_millis(400);

pub fn start(shared: Shared) {
    println!("buttons_watch={LOG}");
    std::thread::Builder::new()
        .name("buttons".into())
        .spawn(move || follow(shared))
        .ok();
}

fn follow(shared: Shared) {
    let path = PathBuf::from(LOG);
    let mut file = std::fs::File::open(&path).ok();
    let mut inode = inode_of(&path);
    if let Some(handle) = &mut file {
        let _ = handle.seek(SeekFrom::End(0));
    }
    let mut buffer = [0u8; 4096];
    let mut last = Instant::now() - DEBOUNCE;
    loop {
        let Some(handle) = &mut file else {
            std::thread::sleep(Duration::from_secs(2));
            file = std::fs::File::open(&path).ok();
            if let Some(handle) = &mut file {
                let _ = handle.seek(SeekFrom::Start(0));
                inode = inode_of(&path);
            }
            continue;
        };
        match handle.read(&mut buffer) {
            Ok(0) => {
                let current = inode_of(&path);
                if current != 0 && current != inode {
                    file = std::fs::File::open(&path).ok();
                    inode = current;
                    continue;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            Ok(read) => {
                let text = String::from_utf8_lossy(&buffer[..read]);
                for line in text.lines() {
                    let Some(action) = key_action(line) else {
                        continue;
                    };
                    if last.elapsed() < DEBOUNCE {
                        continue;
                    }
                    last = Instant::now();
                    dispatch(&shared, action);
                }
            }
            Err(_) => {
                std::thread::sleep(Duration::from_secs(1));
                file = std::fs::File::open(&path).ok();
                inode = inode_of(&path);
            }
        }
    }
}

/// Translate a panel press into a player action.
pub fn key_action(line: &str) -> Option<&'static str> {
    if !line.contains("addDirectives") {
        return None;
    }
    // The station's own pause (our blocking command) is logged as `.Keyboard`;
    // it must never be mistaken for a press.
    if line.contains(".Keyboard") {
        return None;
    }
    if line.contains("playback_toggle_play_pause") {
        return Some("toggle");
    }
    if line.contains("playback_next") {
        return Some("next");
    }
    if line.contains("playback_prev") {
        return Some("previous");
    }
    None
}

fn dispatch(shared: &Shared, action: &str) {
    // The panel belongs to the station unless Apple Music owns the speaker.
    let (mode, state) = match shared.view.try_read() {
        Ok(view) if !view.station_owns_transport(&shared.config) => {
            (view.mode.clone(), view.state.clone())
        }
        _ => return,
    };
    if mode != "apple" {
        return;
    }
    let action = match action {
        "toggle" => {
            if state == "playing" {
                "pause"
            } else {
                "resume"
            }
        }
        other => other,
    };
    let revision = shared.begin_intent(action);
    let sent = shared.tx.try_send(Job {
        action: action.into(),
        query: String::new(),
        voice: false,
        reply: None,
        at: Instant::now(),
        revision,
    });
    println!("button action={action} sent={}", sent.is_ok());
}

fn inode_of(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map(|m| m.ino()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "[1808:1841] [2026-11-26 12:42:42.347] [sdk] [info] \
                          [directive_sequencer.cpp:663] addDirectives  ";

    #[test]
    fn panel_presses_map_to_actions() {
        assert_eq!(
            key_action(&format!(
                "{PREFIX}[(xx1)playback_toggle_play_pause.PlaybackControlCapability]"
            )),
            Some("toggle")
        );
        assert_eq!(
            key_action(&format!(
                "{PREFIX}[(xx2)playback_next.PlaybackControlCapability] CONTENT_CHANNEL=[x]"
            )),
            Some("next")
        );
        assert_eq!(
            key_action(&format!(
                "{PREFIX}[(xx3)playback_prev.PlaybackControlCapability] CONTENT_CHANNEL=[x]"
            )),
            Some("previous")
        );
    }

    #[test]
    fn our_own_pause_is_not_a_press() {
        assert_eq!(
            key_action(&format!("{PREFIX}[(xx4)playback_pause.Keyboard]")),
            None
        );
        assert_eq!(
            key_action(&format!("{PREFIX}[(xx5)audio_stop.Keyboard]")),
            None
        );
        // Follow-up directives of the same press are ignored too.
        assert_eq!(
            key_action(&format!(
                "{PREFIX}[(xx6)audio_client_next_track.PlaybackControlCapability]"
            )),
            None
        );
        assert_eq!(key_action(&format!("{PREFIX}[(xx7)volume_set]")), None);
        assert_eq!(key_action("State changed from GST_STATE_PLAYING"), None);
    }
}
