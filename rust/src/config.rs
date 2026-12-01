use anyhow::{ensure, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};
#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AirplayBackend {
    #[default]
    Builtin,
    StationAirplay,
}

#[derive(Clone, Deserialize)]
pub struct Config {
    pub apple_app_token: String,
    pub apple_user_token: String,
    pub agent_token: String,
    #[serde(default = "ffmpeg")]
    pub ffmpeg: String,
    #[serde(default = "aplay")]
    pub aplay: String,
    #[serde(default = "pcm")]
    pub pcm: String,
    #[serde(default = "volume_limit")]
    pub audio_volume_limit: f64,
    #[serde(default = "native_volume_file")]
    pub native_volume_file: PathBuf,
    #[serde(default = "native_volume_max")]
    pub native_volume_max: f64,
    #[serde(default = "port")]
    pub port: u16,
    #[serde(default = "ipc_port")]
    pub recognition_port: u16,
    #[serde(default = "download_limit")]
    pub max_download_bytes: u64,
    #[serde(default = "airplay_enabled")]
    pub airplay_enabled: bool,
    #[serde(default)]
    pub airplay_backend: AirplayBackend,
    #[serde(default)]
    pub airplay_name: Option<String>,
    #[serde(default = "airplay_port")]
    pub airplay_port: u16,
    /// Optional `AA:BB:CC:DD:EE:FF` override; otherwise the Wi-Fi MAC is used.
    #[serde(default)]
    pub airplay_hwaddr: Option<String>,
    #[serde(default)]
    pub airplay_password: Option<String>,
    /// How long the queue stays muted after the phone stops sending audio, so
    /// short gaps between AirPlay tracks do not unmute the local music.
    #[serde(default = "airplay_release_ms")]
    pub airplay_release_ms: u64,
    /// SysV key of the firmware dmix instance behind `pcm`; stale segments left
    /// by a killed client make the next ALSA open hang.
    #[serde(default = "dmix_ipc_key")]
    pub dmix_ipc_key: u32,
    /// Watch the media daemon for alarms, timers, calls and Alice's answers.
    #[serde(default = "system_enabled")]
    pub system_enabled: bool,
    #[serde(default = "system_log")]
    pub system_log: String,
    /// Silence shorter than this is part of the same system sound.
    #[serde(default = "system_grace_ms")]
    pub system_grace_ms: u64,
    /// System sounds longer than this keep the queue paused afterwards.
    #[serde(default = "system_resume_max_ms")]
    pub system_resume_max_ms: u64,
    /// How much our own output is lowered while a short system sound plays.
    #[serde(default = "system_duck_percent")]
    pub system_duck_percent: u32,
    /// Bind the AirPlay volume to the speaker's physical volume.
    #[serde(default = "airplay_volume_bind")]
    pub airplay_volume_bind: bool,
    #[serde(default = "airplay_volume_min_db")]
    pub airplay_volume_min_db: f32,
    #[serde(default = "airplay_volume_max")]
    pub airplay_volume_max: u32,
    /// Never take the speaker below this level while AirPlay is bound; the
    /// phone's own mute only silences the AirPlay stream.
    #[serde(default = "airplay_volume_floor")]
    pub airplay_volume_floor: u32,
    /// Maximum volume step per 120 ms, so a jump cannot happen instantly.
    #[serde(default = "airplay_volume_step")]
    pub airplay_volume_step: u32,
    /// Luna API used to change the system volume the same way Quasar does.
    #[serde(default = "luna_url")]
    pub luna_url: String,
    /// Follow the station's five-band equalizer from Quasar's config.
    #[serde(default = "equalizer_enabled")]
    pub equalizer_enabled: bool,
    #[serde(default = "equalizer_config")]
    pub equalizer_config: PathBuf,
    /// Override the automatic preamp (the largest band boost is compensated).
    #[serde(default)]
    pub equalizer_preamp_db: Option<f32>,
    /// Extra gain for the Apple Music queue only; AirPlay is left untouched.
    /// When true (default), PCM goes to the station's ALSA sink untouched:
    /// no equalizer, no make-up/queue gain, no ducking, no limiter.
    #[serde(default = "audio_passthrough_default")]
    pub audio_passthrough: bool,
    #[serde(default = "queue_gain_db")]
    pub queue_gain_db: f32,
    /// Make-up gain for both queue and AirPlay, after the equalizer.
    #[serde(default = "content_gain_db")]
    pub content_gain_db: f32,
    #[serde(default)]
    pub quasar: QuasarOptions,
    #[serde(default)]
    pub dependencies: DependencyOptions,
}
/// Runtime dependency policy.
#[derive(Clone, Deserialize)]
pub struct DependencyOptions {
    #[serde(default = "dependency_check")]
    pub check_on_start: bool,
    #[serde(default)]
    pub auto_install: bool,
}
impl Default for DependencyOptions {
    fn default() -> Self {
        Self {
            check_on_start: dependency_check(),
            auto_install: true,
        }
    }
}
fn dependency_check() -> bool {
    true
}
/// How the plugin treats the station's own music in "apple" mode.
#[derive(Clone, Deserialize)]
pub struct QuasarOptions {
    /// "block" (default): cancel the native player and its announcement before
    /// it is heard; "pause": only pause it after it starts; "allow": leave
    /// Yandex Music alone.
    #[serde(default = "native_music_block")]
    pub native_music: String,
}
impl Default for QuasarOptions {
    fn default() -> Self {
        Self {
            native_music: native_music_block(),
        }
    }
}
fn native_volume_file() -> PathBuf {
    "/data/quasar/data/last_vendor_volume".into()
}
fn native_volume_max() -> f64 {
    20.
}
fn aplay() -> String {
    "/usr/bin/aplay".into()
}
fn pcm() -> String {
    "plug:dmix_spk".into()
}
fn volume_limit() -> f64 {
    1.
}
fn ffmpeg() -> String {
    "/opt/bin/ffmpeg".into()
}
fn port() -> u16 {
    8099
}
fn ipc_port() -> u16 {
    9875
}
fn download_limit() -> u64 {
    32 * 1024 * 1024
}
fn airplay_enabled() -> bool {
    true
}
fn airplay_port() -> u16 {
    7000
}
fn airplay_release_ms() -> u64 {
    6000
}
fn dmix_ipc_key() -> u32 {
    1024
}
fn system_enabled() -> bool {
    true
}
fn system_log() -> String {
    "/data/quasar/daemons_logs/mediad.log".into()
}
fn system_grace_ms() -> u64 {
    1500
}
fn system_resume_max_ms() -> u64 {
    30_000
}
fn system_duck_percent() -> u32 {
    20
}
fn airplay_volume_bind() -> bool {
    true
}
fn airplay_volume_min_db() -> f32 {
    -30.
}
fn airplay_volume_max() -> u32 {
    100
}
fn airplay_volume_floor() -> u32 {
    10
}
fn airplay_volume_step() -> u32 {
    10
}
fn luna_url() -> String {
    "http://127.0.0.1:8099".into()
}
fn equalizer_enabled() -> bool {
    true
}
fn equalizer_config() -> PathBuf {
    "/data/quasar/data/user_config.dat".into()
}
fn queue_gain_db() -> f32 {
    0.0
}
fn content_gain_db() -> f32 {
    0.0
}
fn audio_passthrough_default() -> bool {
    false
}
fn native_music_block() -> String {
    "block".into()
}
impl Config {
    pub fn station_airplay(&self) -> bool {
        self.airplay_enabled && self.airplay_backend == AirplayBackend::StationAirplay
    }

    pub fn load(private: &Path) -> Result<Self> {
        let c: Self = serde_json::from_slice(&std::fs::read(private.join("config.json"))?)?;
        ensure!(
            c.audio_volume_limit.is_finite() && (0.0..=1.0).contains(&c.audio_volume_limit),
            "Invalid audio volume limit"
        );
        ensure!(
            c.native_volume_max.is_finite() && c.native_volume_max > 0.0,
            "Invalid native volume scale"
        );
        ensure!(
            c.airplay_port > 0 && c.airplay_port != c.port,
            "Invalid AirPlay port"
        );
        ensure!(
            c.airplay_release_ms <= 60_000,
            "Invalid AirPlay release delay"
        );
        ensure!(
            c.airplay_volume_min_db.is_finite()
                && (-60.0..=-5.0).contains(&c.airplay_volume_min_db),
            "Invalid AirPlay volume range"
        );
        ensure!(
            (10..=100).contains(&c.airplay_volume_max)
                && c.airplay_volume_floor <= c.airplay_volume_max
                && (1..=50).contains(&c.airplay_volume_step),
            "Invalid AirPlay volume limits"
        );
        ensure!(
            c.luna_url.starts_with("http://127.0.0.1:"),
            "Luna API must be local"
        );
        ensure!(!c.agent_token.is_empty(), "Missing API token");
        ensure!(
            matches!(c.quasar.native_music.as_str(), "block" | "pause" | "allow"),
            "Invalid quasar.native_music"
        );
        ensure!(
            !c.apple_app_token.starts_with("YOUR_"),
            "Apple Music profile is not configured"
        );
        Ok(c)
    }
}
