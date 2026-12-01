//! System sounds of the station: alarms, timers, calls, notifications and
//! Alice's own answers.
//!
//! Quasar plays all of them through `mediad`, which logs every GStreamer
//! pipeline state change. Watching that log is enough to know how the speaker is
//! being used, and not every sound deserves the same reaction:
//!
//! * `timer`, `calls_*` and Quasar's own music take the speaker — the queue is
//!   muted in place and comes back afterwards;
//! * Alice's voice, notifications, jingles only duck our output, so the music
//!   keeps playing quietly underneath;
//! * the volume beep is ignored completely: changing the volume must never
//!   interrupt playback.
use crate::player::{Job, Shared};
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// Safety valve: a sound that never reports its end is released after this.
const MAX_SOUND_MS: u64 = 900_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Volume beeps and other feedback that must not touch playback at all.
    Ignore,
    /// Short sounds that only lower our output (Alice, notifications).
    Duck,
    /// Alarms, timers and calls: pause the queue, it comes back afterwards.
    Hold,
    /// Quasar's own music (Yandex Music or a stream): pause the queue.
    Media,
}

#[derive(Default)]
pub struct Players {
    live: HashMap<String, Kind>,
    kinds: HashMap<String, Kind>,
    saw_media: bool,
    /// A media pipeline was just classified: the player should cancel it before
    /// it reaches `PLAYING`, not only pause it afterwards.
    media_signal: bool,
    /// Whether the sound that just ended was a station alert.
    last_alert: bool,
}

fn mark_of(line: &str) -> Option<String> {
    let start = line.find("mark=")? + "mark=".len();
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == ']' || c == ';')
        .unwrap_or(rest.len());
    let mark = &rest[..end];
    (!mark.is_empty()).then(|| mark.to_string())
}

fn transition(line: &str) -> Option<(&str, &str)> {
    if let Some(index) = line.find("switchInternalState transition GST_STATE_") {
        let rest = &line[index + "switchInternalState transition GST_STATE_".len()..];
        let (from, rest) = rest.split_once(" -> GST_STATE_")?;
        let to = rest.split_whitespace().next().unwrap_or("");
        return Some((from, to));
    }
    let index = line.find("State changed from GST_STATE_")?;
    let rest = &line[index + "State changed from GST_STATE_".len()..];
    let (from, rest) = rest.split_once(" to GST_STATE_")?;
    let to = rest.split_whitespace().next().unwrap_or("");
    Some((from, to))
}

/// Decide what kind of sound a log line describes.
pub fn classify(line: &str) -> Option<Kind> {
    if line.contains("volume_sound") {
        return Some(Kind::Ignore);
    }
    if line.contains("/system/vendor/quasar/sounds/") {
        let hold = line.contains("timer") || line.contains("calls_") || line.contains("alarm");
        return Some(if hold { Kind::Hold } else { Kind::Duck });
    }
    // Alice's voice pipeline is described by a JSON template that itself
    // contains the words `souphttpsrc` and `location="http`. Check `[voice`
    // before the media patterns, otherwise every TTS answer is mistaken for
    // Yandex Music: the queue is held, `native_music_blocked` fires and the
    // guard cancels the answer it is trying to listen to.
    if line.contains("[voice ") {
        return Some(Kind::Duck);
    }
    if line.contains("type=MEDIA_PLAYER")
        || line.contains("type=STREAM_PLAYER")
        || line.contains("souphttpsrc")
        || line.contains("location=\"http")
        || line.contains("[audio stream=")
    {
        return Some(Kind::Media);
    }
    None
}

impl Players {
    /// Call when the last live sound ended: remember whether it was an alert
    /// (not Quasar's own music) so the queue may resume only after alerts.
    fn ended(&mut self) {
        if self.live.is_empty() {
            self.last_alert = !self.saw_media;
            self.saw_media = false;
        }
    }

    /// Apply one log line. Returns true when the audible state changed.
    pub fn apply(&mut self, line: &str) -> bool {
        let Some(mark) = mark_of(line) else {
            return false;
        };
        if let Some(kind) = classify(line) {
            self.kinds.insert(mark.clone(), kind);
            if kind == Kind::Media {
                // Signal as soon as the native player is created, before it
                // reaches PLAYING: the announcement and the first seconds of
                // Yandex Music must not be heard in "apple" mode.
                self.media_signal = true;
            }
            // The pipeline exists, but nothing is audible until it reaches
            // PLAYING. Adding it to `live` here made a player that was paused
            // during preparation (e.g. our native-music guard) look active
            // forever: every tick tried to pause it again and cancelled Alice.
            if kind == Kind::Ignore {
                self.live.remove(&mark);
            }
        }
        if line.contains("destroy instance") || line.contains("destructed") {
            let was_live = self.live.remove(&mark).is_some();
            self.kinds.remove(&mark);
            if was_live {
                self.ended();
            }
        } else if let Some((from, to)) = transition(line) {
            if to == "PLAYING" && from != "PLAYING" {
                // Without a classification line we must assume someone else's
                // music and pause, never mix.
                let kind = *self.kinds.get(&mark).unwrap_or(&Kind::Hold);
                if kind != Kind::Ignore {
                    self.live.insert(mark, kind);
                    if kind == Kind::Media {
                        self.saw_media = true;
                    }
                }
            } else if from == "PLAYING" && to != "PLAYING" {
                if self.live.remove(&mark).is_some() {
                    self.ended();
                }
            }
        }
        true
    }

    pub fn hold(&self) -> bool {
        self.live
            .values()
            .any(|kind| matches!(kind, Kind::Hold | Kind::Media))
    }

    /// Quasar is playing its own music, not an alarm or Alice.
    pub fn media_live(&self) -> bool {
        self.live.values().any(|kind| *kind == Kind::Media)
    }

    pub fn duck(&self) -> bool {
        self.live.values().any(|kind| *kind == Kind::Duck)
    }

    /// True when the sound that ended was a station alert (not Quasar music).
    pub fn last_alert(&self) -> bool {
        self.last_alert
    }

    /// Consume the one-shot "a native media player appeared" signal.
    pub fn take_media_signal(&mut self) -> bool {
        std::mem::take(&mut self.media_signal)
    }
}

#[derive(Default)]
pub struct State {
    pub hold: AtomicBool,
    pub duck: AtomicBool,
    pub media: AtomicBool,
    pub last_activity: AtomicU64,
    /// The last finished sound was an alert, so the queue may resume.
    pub last_alert: AtomicBool,
}

fn mono_ms() -> u64 {
    crate::player::mono_ms()
}

fn inode_of(path: &std::path::Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map(|m| m.ino()).unwrap_or(0)
}

/// Follow the media daemon's log, surviving rotation.
fn follow(shared: Shared, state: Arc<State>, stop: watch::Receiver<bool>) {
    let path = std::path::PathBuf::from(&shared.config.system_log);
    let mut players = Players::default();
    let mut file = std::fs::File::open(&path).ok();
    let mut inode = inode_of(&path);
    if let Some(handle) = &mut file {
        let _ = handle.seek(SeekFrom::End(0));
    } else {
        eprintln!("system_log_missing path={}", path.display());
    }
    let mut buffer = [0u8; 8192];
    loop {
        if *stop.borrow() {
            return;
        }
        let Some(handle) = &mut file else {
            std::thread::sleep(Duration::from_secs(2));
            file = std::fs::File::open(&path).ok();
            if let Some(handle) = &mut file {
                let _ = handle.seek(SeekFrom::Start(0));
                inode = inode_of(&path);
                players = Players::default();
                println!("system_log_reopen");
            }
            continue;
        };
        match handle.read(&mut buffer) {
            Ok(0) => {
                let current = inode_of(&path);
                if current != 0 && current != inode {
                    file = std::fs::File::open(&path).ok();
                    inode = current;
                    println!("system_log_rotated");
                    continue;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            Ok(read) => {
                let text = String::from_utf8_lossy(&buffer[..read]);
                for line in text.lines() {
                    if players.apply(line) {
                        if players.take_media_signal() {
                            // The player loop is async; the log watcher is a
                            // plain thread, so hand the reaction over through
                            // the job channel instead of spawning a runtime
                            // task without a reactor.
                            let _ = shared.tx.try_send(Job {
                                action: "native_block".into(),
                                query: String::new(),
                                voice: false,
                                reply: None,
                                at: Instant::now(),
                                revision: None,
                            });
                        }
                        state.last_activity.store(mono_ms(), Ordering::Relaxed);
                        state.hold.store(players.hold(), Ordering::Relaxed);
                        state.duck.store(players.duck(), Ordering::Relaxed);
                        state.media.store(players.media_live(), Ordering::Relaxed);
                        if !players.hold() && !players.duck() {
                            state
                                .last_alert
                                .store(players.last_alert(), Ordering::Relaxed);
                        }
                    }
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

fn publish(shared: Shared, state: Arc<State>) {
    let grace = Duration::from_millis(shared.config.system_grace_ms);
    let duck_fraction = (shared.config.system_duck_percent.min(100) as f64) / 100.;
    let mut hold = false;
    let mut duck = false;
    let mut started = 0u64;
    tokio::spawn(async move {
        loop {
            let now = mono_ms();
            let playing_hold = state.hold.load(Ordering::Relaxed);
            let quiet = now.saturating_sub(state.last_activity.load(Ordering::Relaxed));
            let fresh = quiet < grace.as_millis() as u64;
            let mut want_hold = playing_hold || (fresh && hold);
            let mut want_duck = state.duck.load(Ordering::Relaxed) || (fresh && duck && !want_hold);
            if want_hold && hold && now.saturating_sub(started) > MAX_SOUND_MS {
                println!("system_sound=timeout after_ms={}", now - started);
                state.hold.store(false, Ordering::Relaxed);
                want_hold = false;
                want_duck = false;
            }
            if want_hold && !hold {
                started = now;
                println!("system_sound=hold");
            } else if want_duck && !duck {
                if !want_hold {
                    started = now;
                }
                println!("system_sound=duck gain={duck_fraction:.2}");
            } else if !want_hold && !want_duck && (hold || duck) {
                println!(
                    "system_sound=stop duration_ms={}",
                    now.saturating_sub(started)
                );
            }
            if want_hold {
                // The system owns the speaker: our writers emit silence.
                shared
                    .system_muted_until
                    .store(now + 500, Ordering::Relaxed);
            } else if want_duck {
                // Only lower our sources; the queue keeps its position.
                shared.system_duck_until.store(now + 500, Ordering::Relaxed);
            }
            hold = want_hold;
            duck = want_duck;
            let mut view = shared.view.write().await;
            if view.system_active != want_hold || view.system_duck != (want_duck && !want_hold) {
                view.system_active = want_hold;
                view.system_duck = want_duck && !want_hold;
                view.system_media = state.media.load(Ordering::Relaxed);
                if want_hold || want_duck {
                    view.system_alert = state.last_alert.load(Ordering::Relaxed);
                }
            }
            drop(view);
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    });
}

/// Start watching the media daemon log.
pub fn start(shared: Shared) -> Arc<State> {
    let state = Arc::new(State::default());
    if !shared.config.system_enabled {
        println!("system_watch_disabled");
        return state;
    }
    let path = shared.config.system_log.clone();
    let (_stop_tx, stop_rx) = watch::channel(false);
    let follow_shared = shared.clone();
    let follow_state = state.clone();
    std::thread::Builder::new()
        .name("system-log".into())
        .spawn(move || follow(follow_shared, follow_state, stop_rx))
        .ok();
    publish(shared, state.clone());
    println!("system_watch={path}");
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(mark: &str, text: &str) -> String {
        format!(
            "[28920:11299] [2026-11-26 01:20:00.548] [media] [info] \
             [gstreamer_audio_player2.cpp:1170] [file_player mark={mark}] {text}"
        )
    }

    /// Alice's own voice players are tagged `[voice …]` in the log.
    fn voice(mark: &str, text: &str) -> String {
        format!(
            "[28920:11299] [2026-11-26 01:20:00.548] [media] [info] \
             [gstreamer_audio_player2.cpp:1170] [voice mark={mark} live] {text}"
        )
    }

    #[test]
    fn volume_beeps_are_ignored() {
        let mut players = Players::default();
        players.apply(&line(
            "v1",
            "initPipeline: filesrc location=\"/system/vendor/quasar/sounds/common/volume_sound.opus\"",
        ));
        players.apply(&line(
            "v1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(!players.hold());
        assert!(!players.duck());
        players.apply(&line(
            "v1",
            "switchInternalState transition GST_STATE_PLAYING -> GST_STATE_NULL",
        ));
        assert!(!players.hold());
    }

    #[test]
    fn voice_pipeline_template_is_not_media() {
        let voice = r#"[2003:2110] [media] [info] [audio_client.cpp:1311] [voice mark=P2IoCc live] playbackParams[OPUS_STREAM]: {"gstPipeline":"appsrc ! opusdec ! {VOLUME_MASTER} ! {SINK}","SOUPHTTPSRC":{"":"souphttpsrc","location":"{uri}"}}"#;
        assert_eq!(classify(voice), Some(Kind::Duck));
        let mut players = Players::default();
        players.apply(voice);
        players.apply(&line(
            "P2IoCc",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(players.duck());
        assert!(!players.hold());
        assert!(!players.media_live());
    }

    #[test]
    fn alarms_hold_and_come_back() {
        let mut players = Players::default();
        players.apply(&line(
            "t1",
            "initPipeline: filesrc location=\"/system/vendor/quasar/sounds/common/timer.opus\"",
        ));
        players.apply(&line(
            "t1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(players.hold());
        assert!(!players.media_live());
        players.apply(&line(
            "t1",
            "switchInternalState transition GST_STATE_PLAYING -> GST_STATE_NULL",
        ));
        assert!(!players.hold());
        assert!(players.last_alert());
    }

    #[test]
    fn calls_hold_too() {
        let mut players = Players::default();
        players.apply(&line(
            "c1",
            "initPipeline: filesrc location=\"/system/vendor/quasar/sounds/common/calls_ringing_incoming.mp3\"",
        ));
        players.apply(&line(
            "c1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(players.hold());
    }

    #[test]
    fn notifications_only_duck() {
        let mut players = Players::default();
        players.apply(&line(
            "n1",
            "initPipeline: filesrc location=\"/system/vendor/quasar/sounds/common/notification_sound.opus\"",
        ));
        players.apply(&line(
            "n1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(!players.hold());
        assert!(players.duck());
    }

    #[test]
    fn alice_voice_ducks() {
        let mut players = Players::default();
        players.apply(&voice(
            "a1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(!players.hold());
        assert!(players.duck());
    }

    #[test]
    fn stream_players_are_media_too() {
        // Yandex Music plays through `[audio stream=…]` players; a missing
        // classification line must not turn them into a harmless duck.
        let mut players = Players::default();
        players.apply(
            "[2003:10104] [2026-11-26 12:46:37.547] [media] [info] \
             [gstreamer_audio_player2.cpp:1170] [audio stream=152746860 mark=wpkq6c] \
             State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        );
        assert!(players.hold());
        assert!(players.media_live());
        players.apply(
            "[2003:10104] [2026-11-26 12:46:50.000] [media] [info] \
             [gstreamer_audio_player2.cpp:1875] [audio stream=152746860 mark=wpkq6c] \
             switchInternalState transition GST_STATE_PLAYING -> GST_STATE_NULL",
        );
        assert!(!players.hold());
        assert!(!players.last_alert());
    }

    #[test]
    fn paused_before_playing_never_sticks() {
        // Exactly what the native-music guard does: Quasar creates a Yandex
        // Music player, we pause it while it is still READY. The player never
        // reaches PLAYING, so it must not stay "live" forever.
        let mut players = Players::default();
        players.apply(&line(
            "m1",
            "initPipeline: souphttpsrc location=\"https://strm.yandex.net/music\" type=MEDIA_PLAYER",
        ));
        players.apply(&line(
            "m1",
            "State changed from GST_STATE_READY to GST_STATE_PAUSED",
        ));
        assert!(!players.hold());
        assert!(!players.media_live());
        players.apply(&line(
            "m1",
            "switchInternalState transition GST_STATE_PAUSED -> GST_STATE_NULL",
        ));
        assert!(!players.hold());
        assert!(!players.media_live());
    }

    #[test]
    fn media_counts_only_while_playing() {
        let mut players = Players::default();
        players.apply(&line(
            "m1",
            "initPipeline: souphttpsrc location=\"https://strm.yandex.net/music\"",
        ));
        assert!(!players.media_live());
        players.apply(&line(
            "m1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(players.hold());
        assert!(players.media_live());
        players.apply(&line(
            "m1",
            "switchInternalState transition GST_STATE_PLAYING -> GST_STATE_PAUSED",
        ));
        assert!(!players.hold());
        assert!(!players.media_live());
        assert!(!players.last_alert());
    }

    #[test]
    fn quasar_music_is_marked_as_media() {
        let mut players = Players::default();
        players.apply(&line(
            "m1",
            "play, state=IDLE, type=MEDIA_PLAYER, filePath=/x",
        ));
        players.apply(&line(
            "m1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(players.hold());
        assert!(players.media_live());
        players.apply(&line(
            "m1",
            "switchInternalState transition GST_STATE_PLAYING -> GST_STATE_PAUSED",
        ));
        assert!(!players.hold());
        assert!(!players.media_live());
        assert!(!players.last_alert());
    }

    #[test]
    fn native_media_is_signalled_once() {
        let mut players = Players::default();
        players.apply(&line(
            "m1",
            "initPipeline: souphttpsrc location=\"https://strm.yandex.net/music\" type=MEDIA_PLAYER",
        ));
        assert!(players.take_media_signal());
        assert!(!players.take_media_signal());
        players.apply(&line(
            "m1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(!players.take_media_signal());
    }

    #[test]
    fn alarms_do_not_signal_native_music() {
        let mut players = Players::default();
        players.apply(&line(
            "t1",
            "initPipeline: filesrc location=\"/system/vendor/quasar/sounds/common/timer.opus\"",
        ));
        assert!(!players.take_media_signal());
        players.apply(&line(
            "t1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(!players.take_media_signal());
    }

    #[test]
    fn destroyed_players_are_removed_even_without_a_transition() {
        let mut players = Players::default();
        players.apply(&voice(
            "x1",
            "State changed from GST_STATE_PAUSED to GST_STATE_PLAYING",
        ));
        assert!(players.duck());
        players.apply(&voice("x1", "destructed"));
        assert!(!players.duck());
    }
}
