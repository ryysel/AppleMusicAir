use crate::{
    apple::{Apple, Selection, Track},
    audio::Audio,
    config::Config,
    preferences::Preferences,
    volume::Volume,
    wire,
};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch, RwLock};
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Queue {
    #[serde(default)]
    pub current: Option<Track>,
    #[serde(default, rename = "next")]
    pub upcoming: Vec<Track>,
    #[serde(default)]
    pub history: Vec<Track>,
    #[serde(default)]
    pub seen: HashSet<String>,
    #[serde(default)]
    pub seed: Option<String>,
    /// Station the queue refills from: "Моя станция", Discovery or radio by
    /// artist/song/genre. Personal radio survives restarts.
    #[serde(default)]
    pub radio: Option<String>,
    /// Human readable station name, for the status and the intro.
    #[serde(default)]
    pub station: Option<String>,
    /// Where the queue came from: radio, charts, genre, library and so on.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub position: f64,
}
#[derive(Clone)]
pub struct View {
    pub queue: Queue,
    pub state: String,
    pub airplay: bool,
    pub airplay_attached: bool,
    pub station_session: Option<crate::station_airplay::Session>,
    /// Track metadata reported by the phone, when it sends any.
    pub airplay_track: Option<String>,
    /// Quasar is playing an alarm, a timer, a call or Quasar music.
    pub system_active: bool,
    /// A short system sound is playing: we duck instead of pausing.
    pub system_duck: bool,
    /// Quasar's own music (Yandex Music) is playing.
    pub system_media: bool,
    /// A Bluetooth source is streaming through BlueALSA.
    pub bluetooth_active: bool,
    /// Music source owned by the plugin: "native" or "apple".
    pub mode: String,
    /// Playlists are played in a random order.
    pub shuffle: bool,
    /// That sound was a station alert, not Quasar's own music.
    pub system_alert: bool,
    /// Phone volume in dB as last reported (0 dB is full scale).
    pub airplay_volume_db: f32,
    /// Output muted in place for AirPlay while the queue keeps its position.
    pub held: bool,
    pub auto_advances: u64,
    pub error: Option<String>,
    pub last_started: Option<Instant>,
}
impl View {
    pub fn station_owns_transport(&self, config: &Config) -> bool {
        config.station_airplay()
            && self
                .station_session
                .as_ref()
                .is_none_or(|s| s.owns_transport())
    }
}
impl Default for View {
    fn default() -> Self {
        Self {
            queue: Queue::default(),
            state: "paused".into(),
            airplay: false,
            airplay_attached: false,
            station_session: None,
            airplay_track: None,
            system_active: false,
            system_duck: false,
            system_media: false,
            bluetooth_active: false,
            mode: "apple".into(),
            shuffle: false,
            system_alert: false,
            airplay_volume_db: 0.,
            held: false,
            auto_advances: 0,
            error: None,
            last_started: None,
        }
    }
}
#[derive(Clone)]
pub struct Shared {
    pub view: Arc<RwLock<View>>,
    pub volume: Volume,
    pub config: Arc<Config>,
    /// Live `quasar.native_music` policy; can change without a restart.
    pub native_music: Arc<RwLock<String>>,
    pub tx: mpsc::Sender<Job>,
    pub intent: watch::Sender<u64>,
    pub speech: watch::Sender<u64>,
    pub duck: watch::Sender<Option<Instant>>,
    /// Epoch milliseconds until which AirPlay signals are ignored: the moment
    /// the speaker is taken back, the receiver needs a while to let go.
    pub airplay_muted_until: Arc<AtomicU64>,
    /// While a system sound plays (alarm, timer, call), AirPlay is muted.
    pub system_muted_until: Arc<AtomicU64>,
    /// While a short system sound plays (Alice, notification), we only duck.
    pub system_duck_until: Arc<AtomicU64>,
    /// Set the instant the phone streams: the queue stops feeding the sink at once.
    pub hold_now: Arc<AtomicBool>,
    pub station_hold: Arc<AtomicBool>,
    /// A Bluetooth source is streaming.
    pub bluetooth: Arc<AtomicBool>,
    /// Last time we asked the station to pause its own player (a Keyboard
    /// directive of our own must not be taken for a physical button press).
    pub native_pause_at: Arc<AtomicU64>,
    /// The single ALSA sink shared by the queue and AirPlay.
    pub output: Arc<std::sync::Mutex<Option<crate::audio::Output>>>,
}
pub struct Job {
    pub action: String,
    pub query: String,
    pub voice: bool,
    pub reply: Option<oneshot::Sender<Result<String>>>,
    pub at: Instant,
    pub revision: Option<u64>,
}
/// Why the queue is muted in place. The station's own sounds outrank AirPlay:
/// an alarm or a call must be heard, so the phone is paused for them too.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HoldReason {
    AirPlay,
    System,
    Bluetooth,
}

/// Actions that can only run when the speaker is ours. While AirPlay streams,
/// these end the phone's session instead of being refused. Transport commands
/// (resume/next/previous) are forwarded to the phone and must not preempt it.
fn needs_airplay_release(action: &str) -> bool {
    matches!(
        action,
        "play"
            | "auto"
            | "artist"
            | "album"
            | "playlist"
            | "library"
            | "favorites"
            | "similar"
            | "radio"
            | "charts"
            | "genre"
            | "for_you"
            | "recent"
            | "library_playlists"
            | "library_playlist"
            | "library_albums"
            | "library_artists"
            | "artist_albums"
            | "lyrics"
            | "smart"
            | "seek"
            | "dislike"
    )
}
pub fn station_selection(action: &str) -> bool {
    needs_airplay_release(action) && !matches!(action, "seek" | "dislike")
}
fn music_intro(title: &str) -> String {
    let tags = regex::Regex::new(r"<[^>]{0,200}>").expect("static title pattern");
    let title = tags.replace_all(title, "");
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = title.chars().take(80).collect::<String>();
    let title = title.trim().trim_end_matches(['.', '!', '?']);
    format!(
        "Включаю {}.",
        if title.is_empty() {
            "песню"
        } else {
            title
        }
    )
}
async fn current_job<T>(
    mut intents: watch::Receiver<u64>,
    revision: u64,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    if *intents.borrow_and_update() != revision {
        return None;
    }
    tokio::select! { biased; _=intents.changed()=>None, result=work=>Some(result) }
}
/// Milliseconds of monotonic uptime. The firmware kernel has no 64-bit time
/// syscall, so only the monotonic clock is used for timing decisions.
pub(crate) fn mono_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}
impl Shared {
    /// Stop reacting to AirPlay for a while after taking the speaker back.
    pub fn mute_airplay(&self, duration: Duration) {
        self.airplay_muted_until
            .store(mono_ms() + duration.as_millis() as u64, Ordering::Relaxed);
    }
    pub fn airplay_muted(&self) -> bool {
        self.airplay_muted_until.load(Ordering::Relaxed) > mono_ms()
    }
    pub fn begin_intent(&self, action: &str) -> Option<u64> {
        if matches!(
            action,
            "announce_now" | "now" | "speak_text" | "like" | "dislike"
        ) {
            return None;
        }
        self.intent.send_modify(|r| *r = r.wrapping_add(1));
        Some(*self.intent.borrow())
    }
    pub async fn command(&self, action: &str, query: &str, voice: bool) -> Result<String> {
        let (tx, rx) = oneshot::channel();
        let revision = self.begin_intent(action);
        self.tx
            .send(Job {
                action: action.into(),
                query: query.into(),
                voice,
                reply: Some(tx),
                at: Instant::now(),
                revision,
            })
            .await
            .map_err(|_| anyhow!("Player stopped"))?;
        tokio::time::timeout(Duration::from_secs(100), rx)
            .await?
            .map_err(|_| anyhow!("Player stopped"))?
    }
    pub async fn status(&self) -> Value {
        let v = self.view.read().await;
        let native = self.volume.snapshot();
        let native_music = self.native_music.read().await.clone();
        json!({"state":v.state,"current":v.queue.current,"next":v.queue.upcoming.iter().take(5).collect::<Vec<_>>(),"position":v.queue.position,"duration":v.queue.current.as_ref().map(|t|t.duration).unwrap_or(0.),"auto_advances":v.auto_advances,"airplay_active":v.airplay,"airplay_attached":v.airplay_attached,"station_airplay_ready":self.config.station_airplay().then(|| v.station_session.is_some()),"airplay_track":v.airplay_track,"mode":v.mode,"shuffle":v.shuffle,"native_music":native_music,"system_active":v.system_active,"system_duck":v.system_duck,"system_media":v.system_media,"bluetooth_active":v.bluetooth_active,"system_alert":v.system_alert,"airplay_volume_db":v.airplay_volume_db,"held":v.held,"radio":v.queue.radio,"station":v.queue.station,"source":v.queue.source,"last_error":v.error,"volume":native["volume"],"playback_backend":"alsa","voice_connected":*self.speech.borrow()!=u64::MAX,"implementation":"rust","version":env!("CARGO_PKG_VERSION")})
    }
    pub fn speak(&self, text: String) {
        let this = self.clone();
        tokio::spawn(async move {
            let mark = Instant::now() + Duration::from_secs(65);
            this.duck.send_replace(Some(mark));
            let _ = wire::speak(this.config.recognition_port, &text).await;
            this.duck.send_if_modified(|v| {
                if *v == Some(mark) {
                    *v = None;
                    true
                } else {
                    false
                }
            });
        });
    }
}
type Recommendations = tokio::task::JoinHandle<Result<(String, Vec<Track>)>>;
pub struct Player {
    pub shared: Shared,
    apple: Apple,
    private: PathBuf,
    view: View,
    audio: Audio,
    prefetch: Option<tokio::task::JoinHandle<()>>,
    last_checkpoint: Instant,
    recommendations: Option<Recommendations>,
    /// A station batch is being fetched in the background for a radio queue.
    radio_refill: Option<tokio::task::JoinHandle<Result<Vec<Track>>>>,
    preferences: Result<Preferences>,
    /// Local ALSA sink health: a wedged dmix leaves the player "playing" in silence.
    stall_at: Instant,
    stall_pos: f64,
    recovery_at: Instant,
    /// Why the queue is muted in place right now, if it is.
    hold_reason: Option<HoldReason>,
    /// When the current hold started, used to decide about auto-resume.
    hold_since: Option<Instant>,
    /// The phone was paused because a system sound took the speaker.
    system_airplay_paused: bool,
    station_paused_for_system: Option<crate::station_airplay::Session>,
    /// Resume the queue once a Quasar music player we cancelled goes away.
    resume_after_block: bool,
    /// Last time we asked Quasar to stop its own music.
    native_guard_at: Option<Instant>,
    /// How many times the station restarted its music since it went quiet.
    native_attempts: u32,
}
impl Player {
    pub fn new(apple: Apple, volume: Volume, private: PathBuf) -> (Self, mpsc::Receiver<Job>) {
        let preferences = Preferences::load(&private);
        let queue = std::fs::read(private.join("queue.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let last_started = std::fs::metadata(private.join("queue.json"))
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|time| time.elapsed().ok())
            .filter(|age| *age < Duration::from_secs(3600))
            .map(|age| Instant::now() - age);
        let mode = preferences
            .as_ref()
            .map(|preferences| preferences.mode().to_string())
            .unwrap_or_else(|_| "apple".into());
        let shuffle = preferences
            .as_ref()
            .map(|preferences| preferences.shuffle())
            .unwrap_or(false);
        let native_music = preferences
            .as_ref()
            .ok()
            .and_then(|preferences| preferences.native_music())
            .map(str::to_string)
            .unwrap_or_else(|| apple.config.quasar.native_music.clone());
        let view = View {
            queue,
            last_started,
            mode,
            shuffle,
            ..View::default()
        };
        let (tx, rx) = mpsc::channel(8);
        let shared = Shared {
            view: Arc::new(RwLock::new(view.clone())),
            volume,
            config: apple.config.clone(),
            native_music: Arc::new(RwLock::new(native_music)),
            tx,
            intent: watch::channel(0).0,
            speech: watch::channel(u64::MAX).0,
            duck: watch::channel(None).0,
            airplay_muted_until: Arc::new(AtomicU64::new(0)),
            system_muted_until: Arc::new(AtomicU64::new(0)),
            system_duck_until: Arc::new(AtomicU64::new(0)),
            hold_now: Arc::new(AtomicBool::new(false)),
            station_hold: Arc::new(AtomicBool::new(apple.config.station_airplay())),
            bluetooth: Arc::new(AtomicBool::new(false)),
            native_pause_at: Arc::new(AtomicU64::new(0)),
            output: Arc::new(std::sync::Mutex::new(None)),
        };
        let mut audio = Audio::default();
        audio.station_hold = shared.station_hold.clone();
        audio.share_please_hold(shared.hold_now.clone());
        audio.share_duck(shared.duck.subscribe(), shared.system_duck_until.clone());
        (
            Self {
                shared,
                apple,
                private,
                view,
                audio,
                prefetch: None,
                last_checkpoint: Instant::now(),
                recommendations: None,
                radio_refill: None,
                preferences,
                stall_at: Instant::now(),
                stall_pos: 0.,
                recovery_at: Instant::now() - Duration::from_secs(60),
                hold_reason: None,
                hold_since: None,
                system_airplay_paused: false,
                station_paused_for_system: None,
                resume_after_block: false,
                native_guard_at: None,
                native_attempts: 0,
            },
            rx,
        )
    }
    async fn publish(&self) {
        let mut out = self.shared.view.write().await;
        let airplay = out.airplay;
        let attached = out.airplay_attached;
        let track = out.airplay_track.clone();
        let system = out.system_active;
        let duck = out.system_duck;
        let media = out.system_media;
        let alert = out.system_alert;
        let volume = out.airplay_volume_db;
        let station_session = out.station_session.take();
        *out = self.view.clone();
        out.airplay = airplay;
        out.airplay_attached = attached;
        out.airplay_track = track;
        out.system_active = system;
        out.system_duck = duck;
        out.system_media = media;
        out.system_alert = alert;
        out.airplay_volume_db = volume;
        out.station_session = station_session;
    }
    async fn checkpoint(&mut self) -> Result<()> {
        let temp = self.private.join("queue.tmp");
        self.view.queue.history = self
            .view
            .queue
            .history
            .iter()
            .rev()
            .take(30)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        tokio::fs::write(&temp, serde_json::to_vec(&self.view.queue)?).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600)).await?;
        }
        tokio::fs::rename(temp, self.private.join("queue.json")).await?;
        self.last_checkpoint = Instant::now();
        Ok(())
    }
    async fn handoff(&self) -> Result<()> {
        // Pause Bluetooth, but never spawn `maind --cli` on every track:
        // that second SDK participant leaves the command spotter component
        // stopped, and the station eventually stops hearing "Алиса".
        // Native Yandex Music is handled by block_native_media when it appears.
        if crate::bt::pause().await {
            self.shared.bluetooth.store(false, Ordering::Relaxed);
        }
        Ok(())
    }
    async fn play(&mut self, t: Track, position: f64, intro: Option<String>) -> Result<()> {
        let prepare = async {
            let at = Instant::now();
            let file = self.apple.prepare(&t).await?;
            println!("music_prepare elapsed_ms={}", at.elapsed().as_millis());
            Ok::<_, anyhow::Error>(file)
        };
        let handoff = async {
            let at = Instant::now();
            self.handoff().await?;
            if let Some(intro) = intro {
                self.shared.speak(intro);
            }
            println!("music_handoff elapsed_ms={}", at.elapsed().as_millis());
            Ok::<_, anyhow::Error>(())
        };
        let (file, ()) = tokio::try_join!(prepare, handoff)?;
        self.finish_station_hold().await?;
        let receiver_busy = {
            let view = self.shared.view.read().await;
            view.airplay || view.station_owns_transport(&self.shared.config)
        };
        if receiver_busy {
            bail!("Сначала отключите AirPlay на телефоне.");
        }
        self.audio.start(
            &file,
            position,
            &self.shared.config,
            self.shared.volume.clone(),
            self.shared.duck.subscribe(),
            self.shared.system_duck_until.clone(),
        )?;
        self.refresh_output();
        self.view.held = false;
        self.hold_reason = None;
        // A fresh decoder needs a moment to produce its first block. The stall
        // watchdog must not judge it by the time the previous track spent frozen
        // — that used to restart a just-started track once, from the beginning.
        self.stall_pos = position.max(0.);
        self.stall_at = Instant::now();
        self.view.queue.current = Some(t.clone());
        self.view.queue.position = position.max(0.);
        self.view.queue.seen.insert(t.id.clone());
        self.view.state = "playing".into();
        self.view.error = None;
        self.view.last_started = Some(Instant::now());
        self.checkpoint().await?;
        self.publish().await;
        println!("play song_id={} backend=alsa", t.id);
        let mut keep = vec![t.id];
        if let Some(t) = self.view.queue.upcoming.first() {
            keep.push(t.id.clone());
        }
        self.apple.trim(&keep).await?;
        Ok(())
    }
    async fn recover_sink(&mut self, position: f64) -> Result<()> {
        let track = self.view.queue.current.clone();
        let _ = self.audio.stop();
        // The sink itself stays: killing our only ALSA client would leave the
        // shared dmix without a server and could mute the whole speaker.
        crate::audio::clear_stale_dmix(self.shared.config.dmix_ipc_key).await;
        if let Some(track) = track {
            if self.play(track, position, None).await.is_err() {
                self.view.state = "paused".into();
                self.view.error = Some("Локальный аудиовыход не отвечает.".into());
            }
        }
        Ok(())
    }
    /// Publish the sink handle for AirPlay and replace a dead sink.
    fn refresh_output(&mut self) {
        if !self.audio.sink_alive() {
            match self.audio.open(&self.shared.config) {
                Ok(_) => println!("audio_sink_ready"),
                Err(error) => {
                    eprintln!("audio_sink_failed {error}");
                    return;
                }
            }
        }
        if let Some(output) = self.audio.output() {
            if let Ok(mut slot) = self.shared.output.lock() {
                *slot = Some(output);
            }
        }
    }
    async fn refill(&mut self) -> Result<()> {
        // Radio never ends: ask the station for another batch instead of
        // falling back to the "similar" seed.
        if let Some(station) = self.view.queue.radio.clone() {
            for _ in 0..3 {
                let tracks = self.apple.station_tracks(&station, 10).await?;
                if self.merge_upcoming(tracks) > 0 {
                    return Ok(());
                }
            }
            bail!("Станция пока не отдаёт новые треки.")
        }
        for _ in 0..3 {
            let seed = self
                .view
                .queue
                .seed
                .clone()
                .ok_or_else(|| anyhow!("Сначала назовите песню."))?;
            let tracks = self.apple.similar(&seed).await?;
            if self.merge_upcoming(tracks) > 0 {
                return Ok(());
            }
        }
        bail!("Похожих песен пока нет.")
    }
    /// Append fresh tracks, skipping dislikes, duplicates and what already
    /// played. Returns how many were actually added.
    fn merge_upcoming(&mut self, tracks: Vec<Track>) -> usize {
        let mut ids: HashSet<_> = self
            .view
            .queue
            .upcoming
            .iter()
            .map(|t| t.id.clone())
            .collect();
        let blocked = |id: &str| {
            self.preferences
                .as_ref()
                .map(|preferences| preferences.blocked(id))
                .unwrap_or(false)
        };
        let mut added = 0;
        for track in tracks {
            if !blocked(&track.id)
                && !self.view.queue.seen.contains(&track.id)
                && ids.insert(track.id.clone())
            {
                self.view.queue.upcoming.push(track);
                added += 1;
            }
        }
        added
    }
    /// Ask the station for the next batch before the queue runs dry, so a
    /// radio track never waits for the network.
    fn prefetch_station(&mut self) {
        if self.view.queue.upcoming.len() >= 3 {
            return;
        }
        if self.radio_refill.is_some() {
            // A finished batch is merged by `observe`; replacing the handle
            // here would throw those tracks away.
            return;
        }
        let Some(station) = self.view.queue.radio.clone() else {
            return;
        };
        let apple = self.apple.clone();
        self.radio_refill = Some(tokio::spawn(async move {
            apple.station_tracks(&station, 10).await
        }));
    }
    async fn prefetch(&mut self) {
        if self.filter_upcoming().is_err() {
            return;
        }
        if self.view.queue.radio.is_some() {
            self.prefetch_station();
        } else if self.view.queue.upcoming.is_empty() {
            if self.recommendations.is_none() {
                if let Some(seed) = self.view.queue.seed.clone() {
                    let apple = self.apple.clone();
                    self.recommendations = Some(tokio::spawn(async move {
                        let tracks = apple.similar(&seed).await?;
                        Ok((seed, tracks))
                    }));
                }
            }
            return;
        }
        if self.prefetch.as_ref().is_some_and(|p| !p.is_finished()) {
            return;
        }
        if let Some(t) = self.view.queue.upcoming.first().cloned() {
            let a = self.apple.clone();
            self.prefetch = Some(tokio::spawn(async move {
                let _ = a.prepare(&t).await;
            }));
        }
    }
    async fn next(&mut self) -> Result<String> {
        self.filter_upcoming()?;
        if self.view.queue.upcoming.is_empty() {
            self.refill().await?;
        }
        let t = self
            .view
            .queue
            .upcoming
            .first()
            .cloned()
            .ok_or_else(|| anyhow!("Нет следующей песни."))?;
        let old = self.view.queue.current.clone();
        self.play(t, 0., None).await?;
        self.view.queue.upcoming.remove(0);
        if let Some(t) = old {
            self.view.queue.history.push(t);
        }
        self.checkpoint().await?;
        self.prefetch().await;
        Ok("Дальше.".into())
    }
    fn filter_upcoming(&mut self) -> Result<()> {
        let preferences = self
            .preferences
            .as_ref()
            .map_err(|_| anyhow!("Не удалось прочитать оценки."))?;
        self.view
            .queue
            .upcoming
            .retain(|t| !preferences.blocked(&t.id));
        Ok(())
    }
    async fn rate_current(&mut self, liked: bool, voice: bool) -> Result<String> {
        let track = self
            .view
            .queue
            .current
            .clone()
            .ok_or_else(|| anyhow!("Сначала включите песню."))?;
        // Apple's own rating first: it is what the phone and "Любимые треки" show.
        let rated = self.apple.rate(&track.id, liked).await;
        match &rated {
            Ok(()) => println!(
                "apple_rate song_id={} value={}",
                track.id,
                if liked { 1 } else { -1 }
            ),
            Err(error) => println!("apple_rate_failed song_id={} error={error}", track.id),
        }
        let mut preferences = self
            .preferences
            .as_ref()
            .map_err(|_| anyhow!("Не удалось прочитать оценки."))?
            .clone();
        preferences.rate(track, liked);
        preferences.save(&self.private).await?;
        self.preferences = Ok(preferences);
        let message = match (&rated, liked) {
            (Ok(()), true) => "Добавила в любимые.",
            (Ok(()), false) => "Больше не предложу.",
            (Err(_), true) => "Запомнила локально, но Apple Music не приняла оценку.",
            (Err(_), false) => "Больше не предложу. Apple Music не приняла оценку.",
        };
        if voice {
            self.shared.speak(message.into());
        }
        if let Err(error) = &rated {
            self.view.error = Some(error.to_string());
        }
        if !liked {
            if let Some(task) = self.prefetch.take() {
                task.abort();
                let _ = task.await;
            }
            self.filter_upcoming()?;
            let playing = self.view.state == "playing";
            if playing {
                self.view.queue.position = self.audio.stop();
                self.view.state = "paused".into();
                // The rating is already durable. If no replacement is available,
                // stay paused instead of restoring the rejected track on failure.
                if self.next().await.is_err() {
                    self.view.error = Some("Оценка сохранена, следующая песня недоступна.".into());
                }
            }
            if self.checkpoint().await.is_err() {
                eprintln!("rating_queue_checkpoint_failed");
            }
        }
        Ok(message.into())
    }
    /// Take the speaker back from a phone. The receiver is ours, so asking the
    /// phone to pause with a normal DACP command is enough: no firewall tricks,
    /// no restarts.
    async fn release_airplay(&mut self) {
        let paused = tokio::task::spawn_blocking(crate::raop::pause)
            .await
            .unwrap_or(false);
        println!("airplay_preempt paused={paused}");
        // Mute our AirPlay output immediately and keep the queue from yielding
        // again while the phone finishes pausing and stops sending packets.
        let cfg = &self.shared.config;
        self.shared
            .mute_airplay(Duration::from_millis(cfg.airplay_release_ms + 3000));
        {
            let mut view = self.shared.view.write().await;
            view.airplay = false;
            view.airplay_attached = false;
        }
        // AirPlay set this the moment the phone started streaming. During a
        // long catalog search `sync_hold` cannot run, and the sink would drop
        // every queue block while `hold_now` stayed set: the queue raced
        // through tracks in silence. Clear it before the selection starts.
        self.shared.hold_now.store(false, Ordering::Relaxed);
        self.hold_reason = None;
        if self.view.held {
            self.audio.set_hold(false);
            self.view.held = false;
        }
    }
    /// Liked songs: Apple's own playlist first, the local list as a fallback.
    async fn favorites_selection(&mut self) -> Selection {
        let local = self
            .preferences
            .as_ref()
            .map(|preferences| preferences.favorites())
            .unwrap_or_default();
        let tracks = match self.apple.favorites().await {
            Ok(tracks) if !tracks.is_empty() => {
                // Apple lists the playlist newest first, which is the order
                // «Любимые треки» is normally played in.
                println!(
                    "favorites_source=apple count={} order=as_listed",
                    tracks.len()
                );
                tracks
            }
            Ok(_) => {
                println!("favorites_source=local reason=empty");
                local
            }
            Err(error) => {
                println!("favorites_source=local reason={error}");
                local
            }
        };
        Selection::tracks(tracks, "favorites", Some("любимые треки".into()))
    }
    /// Radio around the current track: its station, or a radio of its artist.
    async fn current_radio(&self, query: &str) -> Result<Selection> {
        let Some(track) = self.view.queue.current.clone() else {
            // Nothing is playing: "похожие исполнители" still means the
            // personal station, not an error in front of Alice.
            return self.apple.radio("personal").await;
        };
        let query = if query == "current_artist" && !track.artist.trim().is_empty() {
            format!("artist:{}", track.artist)
        } else {
            format!("songid:{}", track.id)
        };
        self.apple.radio(&query).await
    }
    /// Replace the queue with a freshly resolved selection and start playing.
    async fn start_selection(&mut self, selection: Selection, voice: bool) -> Result<String> {
        let Selection {
            mut tracks,
            radio,
            name,
            source,
        } = selection;
        if self.view.shuffle {
            shuffle_tracks(&mut tracks);
            println!("queue_shuffled count={}", tracks.len());
        }
        if tracks.is_empty() {
            bail!("В Apple Music ничего не найдено.");
        }
        let first = tracks.remove(0);
        let name = name.filter(|name| !name.trim().is_empty());
        let intro = voice.then(|| match &name {
            Some(name) => music_intro(name),
            None => music_intro(&first.title),
        });
        self.view.queue = Queue {
            seed: Some(first.id.clone()),
            upcoming: tracks,
            radio: radio.as_ref().map(|station| station.id.clone()),
            station: radio.as_ref().map(|station| station.name.clone()),
            source: Some(source),
            ..Queue::default()
        };
        if let Some(station) = &self.view.queue.station {
            println!("radio_station={station}");
        }
        self.filter_upcoming()?;
        self.play(first, 0., intro).await?;
        self.prefetch().await;
        Ok("Включаю.".into())
    }
    async fn execute(&mut self, j: &Job) -> Result<String> {
        // Quasar created a native media player: cancel it and its announcement
        // before it reaches the speaker. This job carries no revision, so it
        // must not cancel a music search the user just made.
        if j.action == "native_block" {
            self.block_native_media().await?;
            return Ok(String::new());
        }
        let external = self.shared.config.station_airplay();
        let (airplay, attached, station_owned, session) = {
            let view = self.shared.view.read().await;
            (
                view.airplay,
                view.airplay_attached,
                view.station_owns_transport(&self.shared.config),
                view.station_session.clone(),
            )
        };
        if station_owned && !matches!(j.action.as_str(), "mode" | "local_shutdown") {
            let session = session
                .as_ref()
                .ok_or_else(|| anyhow!("Нет связи со Station-airplay."))?;
            if station_selection(&j.action) && (j.voice || j.reply.is_some()) {
                crate::station_airplay::release(&self.shared, session).await?;
                self.station_paused_for_system = None;
                self.finish_station_hold().await?;
            } else if let Some(method) = crate::station_airplay::transport_method(&j.action) {
                // Voice and button events already reach Station-airplay. Only an
                // explicit local API call needs to be forwarded to the sender.
                if j.reply.is_some() {
                    crate::station_airplay::command(session, method).await?;
                }
                return Ok("AirPlay.".into());
            } else {
                bail!("Сейчас колонкой управляет Station-airplay.");
            }
        }
        // Transport belongs to the phone while its AirPlay session is attached.
        // Pausing it and resuming our queue caused a tug-of-war: the phone
        // reconnected, took the speaker back, and the queue stayed held.
        if !external
            && (airplay || attached)
            && matches!(j.action.as_str(), "resume" | "next" | "previous")
        {
            let action = j.action.clone();
            let sent = tokio::task::spawn_blocking(move || match action.as_str() {
                "resume" => crate::raop::resume(),
                "next" => crate::raop::next_track(),
                _ => crate::raop::previous_track(),
            })
            .await
            .unwrap_or(false);
            if sent {
                println!("airplay_remote action={}", j.action);
                return Ok(match j.action.as_str() {
                    "resume" => "Продолжаю.".into(),
                    "next" => "Следующая.".into(),
                    _ => "Предыдущая.".into(),
                });
            }
            if airplay {
                bail!("Не удалось управлять AirPlay.");
            }
        }
        let released = if !external && (airplay || attached) && needs_airplay_release(&j.action) {
            self.release_airplay().await;
            true
        } else {
            false
        };
        if !external
            && airplay
            && !released
            && !matches!(
                j.action.as_str(),
                "pause" | "stop" | "local_shutdown" | "speak_text"
            )
        {
            bail!("Сейчас играет AirPlay.");
        }
        match j.action.as_str() {
            "mode" => self.switch_mode(&j.query, j.voice).await,
            "shuffle" => self.switch_shuffle(&j.query, j.voice).await,
            "native_music" => self.switch_native_music(&j.query).await,
            "clock" => {
                let enabled = j.query != "off";
                crate::quasar::clock(enabled).await?;
                Ok(if enabled {
                    "Часы включены.".into()
                } else {
                    "Часы выключены.".into()
                })
            }
            "like" => self.rate_current(true, j.voice).await,
            "dislike" => self.rate_current(false, j.voice).await,
            "play" | "auto" | "artist" | "album" | "playlist" | "library" | "favorites"
            | "radio" | "charts" | "genre" | "for_you" | "recent" | "library_playlists"
            | "library_playlist" | "library_albums" | "library_artists" | "artist_albums"
            | "lyrics" | "smart" => {
                // A new selection supersedes speculative work for the old queue.
                if let Some(task) = self.prefetch.take() {
                    task.abort();
                    let _ = task.await;
                }
                if let Some(task) = self.recommendations.take() {
                    task.abort();
                    let _ = task.await;
                }
                if let Some(task) = self.radio_refill.take() {
                    task.abort();
                    let _ = task.await;
                }
                let search_at = Instant::now();
                let selection = if j.action == "favorites" {
                    self.favorites_selection().await
                } else if j.action == "radio" && j.query.starts_with("current") {
                    self.current_radio(&j.query).await?
                } else {
                    self.apple.selection(&j.action, &j.query).await?
                };
                println!(
                    "music_search action={} elapsed_ms={} source={}",
                    j.action,
                    search_at.elapsed().as_millis(),
                    selection.source
                );
                self.start_selection(selection, j.voice).await
            }
            "next" => self.next().await,
            "previous" => {
                let t = self
                    .view
                    .queue
                    .history
                    .last()
                    .cloned()
                    .ok_or_else(|| anyhow!("Предыдущей песни пока нет."))?;
                let old = self.view.queue.current.clone();
                self.play(t, 0., None).await?;
                self.view.queue.history.pop();
                if let Some(t) = old {
                    self.view.queue.upcoming.insert(0, t);
                }
                self.checkpoint().await?;
                self.prefetch().await;
                Ok("Предыдущая.".into())
            }
            "pause" | "stop" | "local_shutdown" => {
                // While the phone streams, "пауза" belongs to the phone.
                let airplay = {
                    let view = self.shared.view.read().await;
                    !external && view.airplay && !view.held
                };
                if airplay {
                    let paused = tokio::task::spawn_blocking(crate::raop::pause)
                        .await
                        .unwrap_or(false);
                    println!("airplay_pause paused={paused}");
                    if paused {
                        self.shared.mute_airplay(Duration::from_millis(4000));
                    }
                }
                if self.audio.active() {
                    self.view.queue.position = self.audio.stop();
                }
                self.view.held = false;
                self.hold_reason = None;
                self.system_airplay_paused = false;
                self.view.state = "paused".into();
                self.checkpoint().await?;
                Ok("Пауза.".into())
            }
            "resume" => {
                if crate::bt::pause().await {
                    self.shared.bluetooth.store(false, Ordering::Relaxed);
                }
                if self.audio.active() {
                    // Either AirPlay ended or the speaker was just taken back:
                    // the sink never stopped, so only the mute has to go.
                    let held = self.audio.held() || self.view.held;
                    self.audio.set_hold(false);
                    self.view.held = false;
                    self.hold_reason = None;
                    self.view.state = "playing".into();
                    if held {
                        println!("airplay_resume position={:.1}", self.audio.position());
                    }
                    if j.voice {
                        self.handoff().await?;
                    }
                } else {
                    let t = self
                        .view
                        .queue
                        .current
                        .clone()
                        .ok_or_else(|| anyhow!("Сначала назовите песню."))?;
                    self.play(t, self.view.queue.position, None).await?;
                }
                self.prefetch().await;
                Ok("Продолжаю.".into())
            }
            "similar" => {
                let t = self
                    .view
                    .queue
                    .current
                    .as_ref()
                    .ok_or_else(|| anyhow!("Сначала назовите песню."))?;
                self.view.queue.seed = Some(t.id.clone());
                self.view.queue.upcoming.clear();
                self.view.queue.seen = HashSet::from([t.id.clone()]);
                self.view.queue.radio = None;
                self.view.queue.station = None;
                self.view.queue.source = Some("similar".into());
                self.next().await
            }
            "speak_text" => {
                self.shared.speak(j.query.chars().take(700).collect());
                Ok("Готово.".into())
            }
            "now" | "announce_now" => {
                let t = self
                    .view
                    .queue
                    .current
                    .as_ref()
                    .ok_or_else(|| anyhow!("Пока ничего не играет."))?;
                let text = format!("{} — {}", t.title, t.artist);
                if j.action == "announce_now" {
                    self.shared.speak(text.clone());
                }
                Ok(text)
            }
            "seek" => {
                let duration = self
                    .view
                    .queue
                    .current
                    .as_ref()
                    .map(|t| t.duration)
                    .unwrap_or(0.);
                let position = j.query.parse::<f64>()?.clamp(0., duration);
                if self.audio.active() {
                    let t = self
                        .view
                        .queue
                        .current
                        .clone()
                        .ok_or_else(|| anyhow!("Сначала назовите песню."))?;
                    self.play(t, position, None).await?;
                } else {
                    self.view.queue.position = position;
                }
                self.checkpoint().await?;
                Ok("Готово.".into())
            }
            _ => bail!("Неизвестная команда."),
        }
    }
    async fn handle_job(&mut self, job: Job) {
        if job.reply.as_ref().is_some_and(|r| r.is_closed())
            || job.at.elapsed() > Duration::from_secs(30)
        {
            return;
        }
        let before = self.view.clone();
        let result = if let Some(revision) = job.revision {
            let intents = self.shared.intent.subscribe();
            match current_job(intents, revision, self.execute(&job)).await {
                Some(result) => result,
                None => {
                    self.audio.stop();
                    self.view = before;
                    self.view.state = "paused".into();
                    self.publish().await;
                    if let Some(reply) = job.reply {
                        let _ = reply.send(Err(anyhow!("Команда заменена новой.")));
                    }
                    return;
                }
            }
        } else {
            self.execute(&job).await
        };
        if result.is_ok()
            && job.voice
            && !matches!(job.action.as_str(), "speak_text" | "announce_now" | "now")
        {
            println!(
                "music_command action={} elapsed_ms={}",
                job.action,
                job.at.elapsed().as_millis()
            );
        }
        if result.is_err() {
            self.view = before;
            self.view.state = if self.audio.active() {
                "playing".into()
            } else {
                "paused".into()
            };
            self.view.error = Some("Не удалось выполнить музыкальную команду.".into());
            if let Err(error) = &result {
                eprintln!("command_failed action={} error={error:#}", job.action);
            }
        }
        self.publish().await;
        if let Some(reply) = job.reply {
            let _ = reply.send(result);
        }
        // Like the recipe, playback failures are logged, not a second spoken reply.
    }
    /// The monitor latches this gate even during slow catalog work. Only the
    /// actor clears it, after saving the interrupted position and seeing idle.
    async fn finish_station_hold(&mut self) -> Result<()> {
        if !self.shared.station_hold.load(Ordering::Relaxed) {
            return Ok(());
        }
        if self.audio.active() {
            self.view.queue.position = self.audio.stop();
            self.view.state = "paused".into();
            self.checkpoint().await?;
        }
        let view = self.shared.view.read().await;
        if !view.station_owns_transport(&self.shared.config) {
            self.shared.station_hold.store(false, Ordering::Relaxed);
        }
        Ok(())
    }
    /// Mute the queue for whatever owns the speaker right now: AirPlay or one of
    /// the station's own sounds (alarm, timer, call, Alice). The position freezes
    /// and the queue picks up from the same second when the sound ends.
    async fn sync_hold(
        &mut self,
        airplay: bool,
        attached: bool,
        system: bool,
        alert: bool,
        bluetooth: bool,
        session: Option<crate::station_airplay::Session>,
    ) -> Result<()> {
        // AirPlay and Bluetooth are both external owners. When AirPlay connects
        // while the phone is streaming, AirPlay takes the speaker and the phone
        // must be paused, otherwise both play into the same sink.
        if airplay && bluetooth {
            if crate::bt::pause().await {
                self.shared.bluetooth.store(false, Ordering::Relaxed);
                println!("airplay_takeover=bluetooth_paused");
            }
        }
        if self.shared.config.station_airplay() {
            self.finish_station_hold().await?;
            if let Some(paused) = self.station_paused_for_system.as_ref() {
                if !session.as_ref().is_some_and(|s| s.same_sender(paused)) {
                    self.station_paused_for_system = None;
                }
            }
            if session.as_ref().is_none_or(|s| s.owns_transport()) {
                self.view.held = true;
                self.hold_reason = Some(HoldReason::AirPlay);
                self.resume_after_block = false;
                if let Some(s) = session {
                    if system && airplay && self.station_paused_for_system.is_none() {
                        if crate::station_airplay::command(&s, "Pause").await.is_ok() {
                            self.station_paused_for_system = Some(s);
                        }
                    } else if !system && self.station_paused_for_system.take().is_some() && !airplay
                    {
                        let _ = crate::station_airplay::command(&s, "Play").await;
                    }
                }
                return Ok(());
            }
        }
        let want = if system {
            Some(HoldReason::System)
        } else if airplay {
            Some(HoldReason::AirPlay)
        } else if bluetooth {
            Some(HoldReason::Bluetooth)
        } else {
            None
        };
        // The system may start while the phone is already streaming: keep trying
        // to pause it so it really stops instead of playing invisibly.
        if self.hold_reason == Some(HoldReason::System) && airplay && !self.system_airplay_paused {
            self.pause_phone().await;
        }
        if want == self.hold_reason {
            // A short BT/notification can set `hold_now` and disappear before
            // the next tick. If there is no active owner, release the sink too,
            // otherwise every queued block is dropped and aplay underruns even
            // though the queue still says "playing".
            if want.is_none() {
                self.shared.hold_now.store(false, Ordering::Relaxed);
            }
            return Ok(());
        }
        match want {
            Some(reason) => {
                let previous = self.hold_reason;
                if previous.is_none() {
                    // Hold even when nothing plays yet: a later "resume" must not
                    // mix with the source that owns the speaker.
                    self.audio.set_hold(true);
                    self.view.held = true;
                    self.hold_since = Some(Instant::now());
                    if self.view.state == "playing" {
                        self.view.state = "paused".into();
                    }
                    println!(
                        "hold_begin reason={reason:?} position={:.1}",
                        self.audio.position()
                    );
                    self.checkpoint().await?;
                }
                self.hold_reason = Some(reason);
                if previous == Some(HoldReason::System) && self.system_airplay_paused {
                    self.resume_phone(attached).await;
                }
                if reason == HoldReason::System && airplay && !self.system_airplay_paused {
                    self.pause_phone().await;
                }
            }
            None => {
                let reason = self.hold_reason.take();
                self.shared.hold_now.store(false, Ordering::Relaxed);
                self.audio.set_hold(false);
                self.view.held = false;
                let phone_was_paused = self.system_airplay_paused;
                self.system_airplay_paused = false;
                let blocked = std::mem::take(&mut self.resume_after_block);
                let held_for = self
                    .hold_since
                    .take()
                    .map(|at| at.elapsed())
                    .unwrap_or_default();
                let short =
                    held_for < Duration::from_millis(self.shared.config.system_resume_max_ms);
                if phone_was_paused {
                    // The phone lost the speaker to the alarm: give it back.
                    self.resume_phone(attached).await;
                    self.view.state = "paused".into();
                    println!(
                        "hold_end reason={reason:?} phone=resumed after_ms={}",
                        held_for.as_millis()
                    );
                } else if blocked && !self.audio.active() {
                    if let Some(track) = self.view.queue.current.clone() {
                        let position = self.view.queue.position;
                        match self.play(track, position, None).await {
                            Ok(()) => {
                                self.view.state = "playing".into();
                                println!(
                                    "hold_end reason={reason:?} blocked=true resumed_queue=1 after_ms={}",
                                    held_for.as_millis()
                                );
                            }
                            Err(error) => {
                                self.view.state = "paused".into();
                                println!(
                                    "hold_end reason={reason:?} blocked=true resume_failed {error}"
                                );
                            }
                        }
                    } else {
                        self.view.state = "paused".into();
                    }
                } else if (blocked || (reason == Some(HoldReason::System) && (alert || short)))
                    && self.audio.active()
                {
                    self.view.state = "playing".into();
                    println!(
                        "hold_end reason={reason:?} blocked={blocked} alert={alert} auto_resume=1 after_ms={}",
                        held_for.as_millis()
                    );
                } else if reason == Some(HoldReason::Bluetooth) && short && self.audio.active() {
                    self.view.state = "playing".into();
                    println!(
                        "hold_end reason=bluetooth auto_resume=1 after_ms={}",
                        held_for.as_millis()
                    );
                } else {
                    self.view.state = "paused".into();
                    println!(
                        "hold_end reason={reason:?} auto_resume=0 after_ms={}",
                        held_for.as_millis()
                    );
                }
                self.checkpoint().await?;
            }
        }
        Ok(())
    }
    /// Pause the phone that is streaming into the speaker.
    async fn pause_phone(&mut self) {
        self.system_airplay_paused = true;
        let paused = tokio::task::spawn_blocking(crate::raop::pause)
            .await
            .unwrap_or(false);
        println!("airplay_system_pause paused={paused}");
        if !paused {
            // Let the next tick retry rather than muting the phone forever.
            self.system_airplay_paused = false;
        }
    }

    /// Send DACP Play to the phone we paused for a system sound.
    async fn resume_phone(&mut self, attached: bool) {
        self.system_airplay_paused = false;
        if !attached {
            println!("airplay_system_resume skipped=disconnected");
            return;
        }
        let resumed = tokio::task::spawn_blocking(crate::raop::resume)
            .await
            .unwrap_or(false);
        println!("airplay_system_resume resumed={resumed}");
    }
    async fn observe(&mut self) -> Result<()> {
        if self
            .radio_refill
            .as_ref()
            .is_some_and(|task| task.is_finished())
        {
            if let Some(task) = self.radio_refill.take() {
                match task.await {
                    Ok(Ok(tracks)) => {
                        if self.merge_upcoming(tracks) > 0 {
                            println!("radio_refill queued={}", self.view.queue.upcoming.len());
                            self.prefetch().await;
                        }
                    }
                    Ok(Err(error)) => println!("radio_refill_failed {error}"),
                    Err(_) => println!("radio_refill_cancelled"),
                }
            }
        }
        if self
            .recommendations
            .as_ref()
            .is_some_and(|task| task.is_finished())
        {
            if let Some(task) = self.recommendations.take() {
                if let Ok(Ok((seed, tracks))) = task.await {
                    if self.view.queue.seed.as_deref() == Some(seed.as_str()) {
                        let mut ids: HashSet<_> = self
                            .view
                            .queue
                            .upcoming
                            .iter()
                            .map(|t| t.id.clone())
                            .collect();
                        for track in tracks {
                            if !self
                                .preferences
                                .as_ref()
                                .map_err(|_| anyhow!("Не удалось прочитать оценки."))?
                                .blocked(&track.id)
                                && !self.view.queue.seen.contains(&track.id)
                                && ids.insert(track.id.clone())
                            {
                                self.view.queue.upcoming.push(track);
                            }
                        }
                        if !self.view.queue.upcoming.is_empty() {
                            self.prefetch().await;
                        }
                    }
                }
            }
        }

        // AirPlay and the station's own sounds (alarm, timer, call, Alice's
        // answer) take the speaker: the queue is muted in place, the position
        // frozen, and the sink stays alive.
        let (airplay, attached, system, alert, session) = {
            let view = self.shared.view.read().await;
            (
                view.airplay,
                view.airplay_attached,
                view.system_active,
                view.system_alert,
                view.station_session.clone(),
            )
        };
        let bluetooth = self.shared.bluetooth.load(Ordering::Relaxed);
        self.view.bluetooth_active = bluetooth;
        self.sync_hold(airplay, attached, system, alert, bluetooth, session)
            .await?;
        if self.audio.active() {
            self.view.queue.position = self.audio.position();
        }
        // A killed or wedged dmix client leaves the shared segment busy: `aplay`
        // reports a prepared stream, never moves a frame, and the queue looks
        // "playing" in silence. Detect the stall and rebuild the sink.
        if self.audio.active() && self.view.state == "playing" && !self.view.held {
            let position = self.audio.position();
            if (position - self.stall_pos).abs() > 0.05 {
                self.stall_pos = position;
                self.stall_at = Instant::now();
            } else if self.stall_at.elapsed() > Duration::from_secs(6)
                && self.recovery_at.elapsed() > Duration::from_secs(15)
            {
                self.recovery_at = Instant::now();
                self.stall_at = Instant::now();
                eprintln!("audio_stalled position={position:.1}");
                self.recover_sink(position).await?;
            }
        }
        if self.audio.finished()? && self.view.state == "playing" {
            self.view.state = "paused".into();
            if self.next().await.is_ok() {
                self.view.auto_advances += 1;
            }
        }
        if self.view.state == "playing" && self.last_checkpoint.elapsed() > Duration::from_secs(60)
        {
            self.checkpoint().await?;
        }
        Ok(())
    }
    /// Cancel a native media player the moment Quasar creates it.
    ///
    /// `guard_native_music` only sees `system_media` once the player reaches
    /// `PLAYING`, which is too late for Alice's "Включаю…" and the first seconds
    /// of the track. `system.rs` therefore also sends a `native_block` job on
    /// the classification line, before playback starts.
    async fn block_native_media(&mut self) -> Result<()> {
        let (mode, policy) = {
            let view = self.shared.view.read().await;
            (
                view.mode.clone(),
                self.shared.native_music.read().await.clone(),
            )
        };
        if self
            .shared
            .view
            .read()
            .await
            .station_owns_transport(&self.shared.config)
            || mode != "apple"
            || policy != "block"
        {
            return Ok(());
        }
        let now = mono_ms();
        let last = self.shared.native_pause_at.load(Ordering::Relaxed);
        if now.saturating_sub(last) < 1200 {
            return Ok(());
        }
        self.shared.native_pause_at.store(now, Ordering::Relaxed);
        let port = self.shared.config.recognition_port;
        tokio::spawn(async move {
            // The lightweight IPC cancel stops Alice's announcement and the
            // queued native playback. Do not spawn `maind --cli` here: on this
            // firmware that second SDK participant restarts mediad, which is
            // heard as the station "going crazy" after "включи чарты".
            let cleared = crate::wire::cancel_dialog(port).await.is_ok();
            println!("native_music_blocked source=signal cleared={cleared}");
        });
        if self.view.queue.current.is_some() {
            self.resume_after_block = true;
        } else {
            println!("native_music_redirect action=library");
            let _ = self.shared.tx.try_send(Job {
                action: "library".into(),
                query: String::new(),
                voice: false,
                reply: None,
                at: Instant::now(),
                revision: self.shared.begin_intent("library"),
            });
        }
        Ok(())
    }

    /// In "apple" mode the station's own music must not play: stop it as soon as
    /// Quasar starts a player, and resume our queue afterwards.
    async fn guard_native_music(&mut self) {
        let (mode, media, policy) = {
            let view = self.shared.view.read().await;
            (
                view.mode.clone(),
                view.system_media,
                self.shared.native_music.read().await.clone(),
            )
        };
        if self
            .shared
            .view
            .read()
            .await
            .station_owns_transport(&self.shared.config)
            || mode != "apple"
            || policy == "allow"
            || !media
        {
            // Nothing of the station's is playing, so the next start is a new
            // event and may be stopped immediately.
            if !media {
                self.native_guard_at = None;
                self.native_attempts = 0;
            }
            return;
        }
        // `system.rs` may already have sent the early `native_block` signal;
        // do not send a second cancellation for the same player.
        if mono_ms().saturating_sub(self.shared.native_pause_at.load(Ordering::Relaxed)) < 1200 {
            return;
        }
        if self
            .native_guard_at
            .is_some_and(|at| at.elapsed() < Duration::from_millis(400))
        {
            return;
        }
        self.native_guard_at = Some(Instant::now());
        // The CLI handshake takes seconds: never block the player loop on it.
        self.shared
            .native_pause_at
            .store(crate::player::mono_ms(), Ordering::Relaxed);
        let port = self.shared.config.recognition_port;
        self.native_attempts = self.native_attempts.saturating_add(1);
        let attempts = self.native_attempts;
        tokio::spawn(async move {
            // Only the lightweight IPC cancel here; see block_native_media.
            let cleared = crate::wire::cancel_dialog(port).await.is_ok();
            println!("native_music_blocked cleared={cleared} attempts={attempts}");
        });
        if self.view.queue.current.is_some() {
            self.resume_after_block = true;
        } else {
            // The station command asked for music: in "apple" mode that means our
            // own library, not Yandex Music.
            println!("native_music_redirect action=library");
            let _ = self.shared.tx.try_send(Job {
                action: "library".into(),
                query: String::new(),
                voice: false,
                reply: None,
                at: Instant::now(),
                revision: self.shared.begin_intent("library"),
            });
        }
    }
    /// Switch the music source between the station's own and Apple Music.
    async fn switch_mode(&mut self, mode: &str, voice: bool) -> Result<String> {
        let mode = if mode == "apple" { "apple" } else { "native" };
        if mode == "native" && self.shared.config.station_airplay() && self.audio.active() {
            self.view.queue.position = self.audio.stop();
            self.view.state = "paused".into();
            self.checkpoint().await?;
        }
        self.view.mode = mode.into();
        if let Ok(preferences) = &mut self.preferences {
            preferences.set_mode(mode);
            if let Err(error) = preferences.save(&self.private).await {
                eprintln!("mode_save_failed {error}");
            }
        }
        println!("mode={mode}");
        self.publish().await;
        if mode == "apple" {
            let media = self.shared.view.read().await.system_media;
            if media {
                tokio::spawn(async move {
                    let stopped = crate::wire::pause_native().await.is_ok();
                    println!("native_music_blocked stopped={stopped}");
                });
                self.resume_after_block = true;
            }
            if voice {
                self.shared
                    .speak("Слушаю Apple Music. Яндекс Музыка отключена.".into());
            }
            Ok("Слушаю Apple Music.".into())
        } else {
            if voice {
                self.shared.speak("Включаю Яндекс Музыку.".into());
            }
            Ok("Включаю Яндекс Музыку.".into())
        }
    }

    /// Change `quasar.native_music` live and persist it in preferences.
    async fn switch_native_music(&mut self, value: &str) -> Result<String> {
        let policy = match value {
            "block" | "pause" | "allow" => value,
            _ => bail!("Неизвестная политика Яндекс Музыки."),
        };
        *self.shared.native_music.write().await = policy.into();
        if let Ok(preferences) = &mut self.preferences {
            preferences.set_native_music(policy);
            if let Err(error) = preferences.save(&self.private).await {
                eprintln!("native_music_save_failed {error}");
            }
        }
        println!("native_music={policy}");
        let message = match policy {
            "block" => "Яндекс Музыка заблокирована.",
            "pause" => "Яндекс Музыка ставится на паузу.",
            _ => "Яндекс Музыка разрешена.",
        };
        self.publish().await;
        Ok(message.into())
    }

    /// Turn the random order of playlists on or off.
    async fn switch_shuffle(&mut self, value: &str, voice: bool) -> Result<String> {
        let on = value != "off";
        if let Ok(preferences) = &mut self.preferences {
            preferences.set_shuffle(on);
            if let Err(error) = preferences.save(&self.private).await {
                eprintln!("shuffle_save_failed {error}");
            }
        }
        self.view.shuffle = on;
        if on {
            // Reshuffle what is still ahead so the current track keeps playing.
            let mut upcoming = std::mem::take(&mut self.view.queue.upcoming);
            shuffle_tracks(&mut upcoming);
            self.view.queue.upcoming = upcoming;
        }
        self.publish().await;
        let message = if on {
            "Случайный порядок включён."
        } else {
            "Играю по порядку."
        };
        println!("shuffle={on}");
        if voice {
            self.shared.speak(message.into());
        }
        Ok(message.into())
    }
    pub async fn run(mut self, mut rx: mpsc::Receiver<Job>) {
        // One sink for the whole lifetime: it also keeps the firmware dmix from
        // losing its server when a track ends or AirPlay takes over.
        crate::audio::clear_stale_dmix(self.shared.config.dmix_ipc_key).await;
        self.refresh_output();
        self.publish().await;
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {
                job=rx.recv()=>match job{Some(job)=>self.handle_job(job).await,None=>break},
                _=tick.tick()=>{
                    if self.observe().await.is_err(){
                        self.audio.stop();
                        self.view.state="paused".into();
                        self.view.error=Some("Ошибка локального аудиовыхода.".into());
                    }
                    if !self.audio.sink_alive() {
                        self.refresh_output();
                    }
                    self.publish().await;
                    self.guard_native_music().await;
                }
            }
        }
        self.audio.stop();
    }
}

/// Fisher–Yates with a tiny xorshift generator: the queue only needs a fair
/// order, and pulling in a random-number crate for it would be overkill.
fn shuffle_tracks(tracks: &mut [Track]) {
    if tracks.len() < 2 {
        return;
    }
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15)
        | 1;
    for index in (1..tracks.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let other = (state % (index as u64 + 1)) as usize;
        tracks.swap(index, other);
    }
}

#[cfg(test)]
mod shuffle_tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: id.into(),
            title: id.into(),
            artist: "test".into(),
            duration: 10.,
        }
    }

    #[test]
    fn shuffle_keeps_the_same_tracks() {
        let ids = |tracks: &[Track]| {
            let mut ids: Vec<String> = tracks.iter().map(|t| t.id.clone()).collect();
            ids.sort();
            ids
        };
        let original: Vec<Track> = (0..20).map(|i| track(&i.to_string())).collect();
        let mut shuffled = original.clone();
        shuffle_tracks(&mut shuffled);
        assert_eq!(ids(&original), ids(&shuffled));
        // A tiny queue must not panic or lose anything.
        let mut one = vec![track("a")];
        shuffle_tracks(&mut one);
        assert_eq!(one.len(), 1);
        shuffle_tracks(&mut []);
    }
}

#[cfg(test)]
mod radio_tests {
    use super::*;
    fn track(id: &str) -> Track {
        Track {
            id: id.into(),
            title: id.into(),
            artist: "Test".into(),
            duration: 10.,
        }
    }
    #[tokio::test]
    async fn radio_refill_skips_seen_and_disliked() {
        let dir = std::env::temp_dir().join(format!("player-radio-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir(&dir).await.unwrap();
        let (mut player, _rx) =
            Player::new(Apple::fixture(dir.clone()), Volume::fixture(), dir.clone());
        let mut preferences = Preferences::load(&dir).unwrap();
        preferences.rate(track("2"), false);
        preferences.save(&dir).await.unwrap();
        player.preferences = Preferences::load(&dir);
        player.view.queue.seen.insert("1".into());
        player.view.queue.radio = Some("ra.u-test".into());
        let added = player.merge_upcoming(vec![track("1"), track("2"), track("3"), track("3")]);
        assert_eq!(added, 1);
        assert_eq!(player.view.queue.upcoming, vec![track("3")]);
        tokio::fs::remove_dir_all(dir).await.unwrap();
    }
}

#[cfg(test)]
mod intro_tests {
    use super::*;
    #[test]
    fn short_intro_contains_only_the_song_title() {
        assert_eq!(music_intro("Babydoll"), "Включаю Babydoll.");
        assert_eq!(
            music_intro("<audio src='x'/> \n Танцуй сама!"),
            "Включаю Танцуй сама."
        );
        assert_eq!(music_intro(""), "Включаю песню.");
        assert!(music_intro(&"я".repeat(500)).chars().count() <= 89);
    }
}

#[cfg(test)]
mod airplay_tests {
    use super::*;
    #[test]
    fn only_speaker_actions_take_the_airplay_session_down() {
        for action in [
            "play",
            "auto",
            "artist",
            "album",
            "playlist",
            "library",
            "favorites",
            "similar",
            "radio",
            "charts",
            "genre",
            "for_you",
            "recent",
            "library_playlists",
            "library_playlist",
            "library_albums",
            "library_artists",
            "artist_albums",
            "seek",
            "dislike",
        ] {
            assert!(needs_airplay_release(action), "{action}");
        }
        for action in [
            "pause",
            "stop",
            "like",
            "now",
            "announce_now",
            "speak_text",
            "resume",
            "next",
            "previous",
        ] {
            assert!(!needs_airplay_release(action), "{action}");
        }
    }
    #[test]
    fn old_queue_files_still_load_without_radio_fields() {
        let queue: Queue = serde_json::from_value(json!({
            "current": null, "next": [], "history": [], "position": 1.0
        }))
        .unwrap();
        assert!(queue.radio.is_none());
        assert!(queue.source.is_none());
    }
    #[tokio::test]
    async fn airplay_release_clears_the_instant_hold() {
        let dir = std::env::temp_dir().join(format!("player-airplay-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir(&dir).await.unwrap();
        let (mut player, _rx) =
            Player::new(Apple::fixture(dir.clone()), Volume::fixture(), dir.clone());
        player.shared.hold_now.store(true, Ordering::Relaxed);
        player.view.airplay = true;
        player.release_airplay().await;
        assert!(!player.shared.hold_now.load(Ordering::Relaxed));
        tokio::fs::remove_dir_all(dir).await.unwrap();
    }
}

#[cfg(test)]
mod rating_tests {
    use super::*;
    fn track(id: &str) -> Track {
        Track {
            id: id.into(),
            title: "Fixture".into(),
            artist: "Test".into(),
            duration: 10.,
        }
    }
    #[tokio::test]
    async fn rating_paused_queue_never_starts_audio_and_persists_filter() {
        let dir = std::env::temp_dir().join(format!("player-ratings-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir(&dir).await.unwrap();
        let (mut player, _rx) =
            Player::new(Apple::fixture(dir.clone()), Volume::fixture(), dir.clone());
        assert!(player.rate_current(true, false).await.is_err());
        player.view.queue.current = Some(track("1"));
        player.view.queue.upcoming = vec![track("1"), track("2")];
        player.rate_current(false, false).await.unwrap();
        assert_eq!(player.view.state, "paused");
        assert!(!player.audio.active());
        assert_eq!(player.view.queue.upcoming, vec![track("2")]);
        let saved = Preferences::load(&dir).unwrap();
        assert!(saved.blocked("1"));
        player.rate_current(true, false).await.unwrap();
        assert!(!player.audio.active());
        let saved = Preferences::load(&dir).unwrap();
        assert_eq!(saved.favorites(), vec![track("1")]);
        tokio::fs::remove_dir_all(dir).await.unwrap();
    }
}
