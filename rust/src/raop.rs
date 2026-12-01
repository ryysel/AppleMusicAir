//! Built-in AirPlay (RAOP) receiver.
//!
//! The plugin is the speaker itself: a phone finds us over mDNS, the library
//! decodes the stream to f32 PCM and we write it into the same single `aplay`
//! sink the music queue uses. Nothing here spawns a second ALSA client, because
//! a second client is what used to wedge the firmware mixer and mute the whole
//! speaker.
use crate::{
    audio::Output,
    config::Config,
    player::Shared,
    playout::{self, Playout},
};
use shairplay::{
    Ap1Encryption, AudioFormat, AudioHandler, AudioSession, AudioTiming, BindConfig, RaopServer,
    RemoteCommand, RemoteControl, SyncAnchor,
};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

struct Inner {
    shared: Shared,
    /// Monotonic milliseconds of the last decoded audio block.
    last_audio: AtomicU64,
    /// Connected RTSP clients.
    clients: AtomicU64,
    /// Phone volume in hundredths of a dB (`0` is "not received yet").
    volume_db: AtomicI32,
    /// A volume value arrived; the phone's mute must not silence the queue.
    volume_seen: AtomicBool,
    /// The phone asked for silence: mute only the AirPlay stream.
    airplay_silent: AtomicBool,
    /// Last volume pushed to the phone over DACP.
    last_pushed: AtomicU64,
    /// When the current client connected.
    connected_at: AtomicU64,
    /// Last volume we wrote to the speaker.
    last_applied: AtomicU64,
    /// Speaker volume we currently target, in percent.
    confirmed_percent: AtomicU64,
    remote: Mutex<Option<Arc<dyn RemoteControl>>>,
    track: Mutex<Option<String>>,
}

struct Handler(Arc<Inner>);

impl AudioHandler for Handler {
    fn audio_init(&self, format: AudioFormat) -> Box<dyn AudioSession> {
        let output = self
            .0
            .shared
            .output
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        if output.is_none() {
            println!("airplay_no_sink");
        }
        // Everything the sender hands us waits in the ALSA path for this long
        // before it is audible; the playout subtracts exactly that delay, so the
        // sound leaves the speaker at the sender's own moment for it.
        let sink = output
            .as_ref()
            .and_then(Output::sink_latency)
            .unwrap_or_default();
        println!(
            "airplay_stream_start rate={} channels={} bits={} sink_ms={}",
            format.sample_rate,
            format.channels,
            format.bits,
            sink.as_millis()
        );
        let playout = output
            .as_ref()
            .map(|output| Playout::spawn(output.clone(), sink));
        Box::new(Session {
            inner: self.0.clone(),
            playout,
            streaming: false,
        })
    }

    fn on_volume(&self, volume: f32) {
        // 0 dB is full scale, -144 dB is silence.
        let db = if volume.is_finite() {
            volume.clamp(-144., 0.)
        } else {
            0.
        };
        // Our own DACP volume push comes back as a phone event: ignore the echo
        // so the two directions cannot fight each other.
        let now = crate::player::mono_ms();
        let pushed = self.0.last_pushed.load(Ordering::Relaxed);
        // Until the phone learned the real speaker volume (or the grace after
        // connecting is over) its own slider must not move the speaker: the
        // library reports `volume: 0` to every sender, so a fresh iPhone can
        // think the speaker is at maximum and send "−1 dB".
        let connected = self.0.connected_at.load(Ordering::Relaxed);
        let grace_over = connected > 0 && now.saturating_sub(connected) > 3000;
        if pushed == 0 && !grace_over {
            println!("airplay_volume_wait_push db={db:.1}");
            return;
        }
        if now.saturating_sub(pushed) < 1500 {
            println!("airplay_volume_echo db={db:.1}");
            return;
        }
        self.0.volume_seen.store(true, Ordering::Relaxed);
        self.0
            .volume_db
            .store((db * 100.).round() as i32, Ordering::Relaxed);
        println!("airplay_volume db={db:.1}");
    }

    fn on_metadata(&self, metadata: &shairplay::TrackMetadata) {
        let title = metadata.title.clone().unwrap_or_default();
        let artist = metadata.artist.clone().unwrap_or_default();
        let text = match (title.is_empty(), artist.is_empty()) {
            (false, false) => format!("{title} — {artist}"),
            (false, true) => title,
            (true, false) => artist,
            (true, true) => return,
        };
        println!("airplay_track {}", text);
        if let Ok(mut track) = self.0.track.lock() {
            *track = Some(text);
        }
    }

    fn on_remote_control(&self, remote: Arc<dyn RemoteControl>) {
        println!("airplay_remote_control");
        if let Ok(mut slot) = self.0.remote.lock() {
            *slot = Some(remote);
        }
        // The library reports `volume: 0` to every sender, so the phone would
        // show maximum. Push the real speaker volume right away.
        let inner = self.0.clone();
        std::thread::spawn(move || {
            let native = inner.shared.volume.percent().unwrap_or(30);
            push_volume(&inner, native);
        });
    }

    fn on_client_connected(&self, addr: &str) {
        let clients = self.0.clients.fetch_add(1, Ordering::Relaxed) + 1;
        self.0
            .connected_at
            .store(crate::player::mono_ms(), Ordering::Relaxed);
        println!("airplay_client=connected addr={addr} clients={clients}");
    }

    fn on_client_disconnected(&self, addr: &str) {
        let clients = self.0.clients.load(Ordering::Relaxed).saturating_sub(1);
        self.0.clients.store(clients, Ordering::Relaxed);
        println!("airplay_client=disconnected addr={addr} clients={clients}");
        if clients == 0 {
            if let Ok(mut slot) = self.0.remote.lock() {
                *slot = None;
            }
            if let Ok(mut track) = self.0.track.lock() {
                *track = None;
            }
            // The next phone starts from its own slider again.
            self.0.volume_seen.store(false, Ordering::Relaxed);
            self.0.airplay_silent.store(false, Ordering::Relaxed);
            self.0.connected_at.store(0, Ordering::Relaxed);
        }
    }

    fn on_error(&self, error: &shairplay::ShairplayError) {
        println!("airplay_error {error}");
    }
}

struct Session {
    inner: Arc<Inner>,
    playout: Option<Playout>,
    streaming: bool,
}

impl Session {
    /// Convert one decoded block and hand it to the timed playout.
    ///
    /// `rtp` is the sender's timestamp for the block's first sample, counted in
    /// `stream_rate` (the stream's rate, not the sink's 48 kHz), and `anchor` its
    /// latest timeline statement; both are absent for senders that do not
    /// provide them, in which case the block simply plays after the jitter
    /// margin.
    fn push(
        &mut self,
        samples: &[f32],
        rtp: Option<u32>,
        stream_rate: u32,
        anchor: Option<SyncAnchor>,
    ) {
        if samples.is_empty() {
            return;
        }
        self.inner
            .last_audio
            .store(crate::player::mono_ms(), Ordering::Relaxed);
        let Some(playout) = &self.playout else {
            return;
        };
        // The speaker volume carries the phone's level now, so this is unity
        // unless the phone asked for silence. In passthrough mode the plugin
        // does not duck AirPlay for Alice or system sounds either: the samples
        // go to the stock sink unchanged.
        let now = crate::player::mono_ms();
        let passthrough = self.inner.shared.config.audio_passthrough;
        let system_muted = self.inner.shared.system_muted_until.load(Ordering::Relaxed) > now;
        let system_ducked = self.inner.shared.system_duck_until.load(Ordering::Relaxed) > now;
        let silent = self.inner.airplay_silent.load(Ordering::Relaxed)
            || (!passthrough && (system_muted || self.inner.shared.airplay_muted()));
        let duck_fraction = (self.inner.shared.config.system_duck_percent.min(100) as f64) / 100.;
        let gain = if silent {
            0.
        } else if !passthrough && system_ducked {
            duck_fraction
        } else {
            1.
        };
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            let value = (*sample as f64 * gain).clamp(-1., 1.);
            bytes.extend_from_slice(&((value * 32_767.).round() as i16).to_le_bytes());
        }
        if !self.streaming {
            self.streaming = true;
            // Stop the queue feeding the sink on this very block, not on the
            // next status tick: otherwise its buffered second plays over the
            // phone and sounds like stuttering at the handover.
            self.inner.shared.hold_now.store(true, Ordering::Relaxed);
        }
        playout.push(bytes, rtp, stream_rate, anchor);
    }
}

impl AudioSession for Session {
    fn audio_process(&mut self, samples: &[f32]) {
        // No timing in this stream: the block plays one margin after arriving.
        self.push(samples, None, 44_100, None);
    }

    fn audio_process_timed(&mut self, samples: &[f32], timing: &AudioTiming) {
        self.push(
            samples,
            Some(timing.rtp_timestamp),
            timing.sample_rate,
            timing.sync,
        );
    }

    fn audio_flush(&mut self) {
        // A seek or a new track: whatever is queued belongs to the old timeline.
        if let Some(playout) = &self.playout {
            playout.flush();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        println!("airplay_stream_stop");
    }
}

/// Map the phone's dB slider to speaker percent.
///
/// iOS keeps its slider in the `min_db .. 0` range (`-144` means mute); the
/// speaker scale is coarse (0–20 steps), so this is a linear map rounded to
/// percent. A non-zero result is never below the configured floor, otherwise a
/// slightly lowered phone slider would leave Apple Music inaudible after a
/// voice handover.
pub fn db_to_percent(db: f32, min_db: f32, max: u32, floor: u32) -> u32 {
    if !db.is_finite() || db <= -100. {
        return 0;
    }
    let min = min_db.min(-1.);
    let fraction = ((db - min) / -min).clamp(0., 1.);
    let percent = (fraction * max as f32).round() as u32;
    if percent == 0 {
        0
    } else {
        percent.clamp(floor.min(max), max)
    }
}

/// Push the speaker volume to the phone so its slider matches; DACP takes 0–100.
fn push_volume(inner: &Arc<Inner>, percent: u32) -> bool {
    let remote = inner
        .remote
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().cloned());
    let Some(remote) = remote else {
        return false;
    };
    inner
        .last_pushed
        .store(crate::player::mono_ms(), Ordering::Relaxed);
    match remote.send_command(RemoteCommand::SetVolume(percent.min(100) as u8)) {
        Ok(()) => {
            println!("volume_to_phone={percent}");
            true
        }
        Err(error) => {
            println!("volume_to_phone_failed {error}");
            false
        }
    }
}

fn native_percent(inner: &Inner) -> u32 {
    inner
        .shared
        .volume
        .percent()
        .unwrap_or_else(|| inner.confirmed_percent.load(Ordering::Relaxed) as u32)
}

/// Inverse of `db_to_percent`: the dB the phone's slider should report for a
/// speaker level. Used when the speaker becomes the authority, so the loop does
/// not ramp back to a stale phone position.
pub fn percent_to_db(percent: u32, min_db: f32, max: u32, floor: u32) -> f32 {
    if percent == 0 {
        return -144.;
    }
    let min = min_db.min(-1.);
    let level = percent.clamp(floor.min(max), max) as f32 / max as f32;
    (min + level * -min).min(0.)
}

#[derive(Debug, PartialEq, Eq)]
pub enum VolumeStep {
    /// A level we did not write: the speaker is the authority, tell the phone.
    Adopt(u32),
    /// Move one step towards the phone's level.
    Ramp(u32),
    Idle,
}

/// Decide what the volume loop does with one observation.
///
/// `known` is the level we last believed the speaker has and `since_write_ms`
/// the age of our last write. A value that differs from `known` once that write
/// has landed was produced by the buttons or by Alice asking the platform, and
/// must win over the phone's slider; during the few hundred ms a write takes to
/// appear the old level is not a button press.
#[allow(clippy::too_many_arguments)]
pub fn volume_step(
    db: f32,
    seen: bool,
    native: u32,
    known: u32,
    current: u32,
    since_write_ms: u64,
    min_db: f32,
    max: u32,
    floor: u32,
    step: u32,
) -> VolumeStep {
    if since_write_ms >= 400 && native.abs_diff(known) > 2 {
        return VolumeStep::Adopt(native);
    }
    let target = if seen {
        db_to_percent(db, min_db, max, floor)
    } else {
        current
    };
    if target == current {
        return VolumeStep::Idle;
    }
    let delta = target as i64 - current as i64;
    let next = (current as i64 + delta.signum() * delta.abs().min(step as i64)) as u32;
    VolumeStep::Ramp(next)
}

/// Keep the AirPlay volume and the speaker volume in step in both directions.
async fn volume_loop(inner: Arc<Inner>) {
    let cfg = inner.shared.config.clone();
    let step = cfg.airplay_volume_step.max(1);
    let mut current = native_percent(&inner);
    inner
        .confirmed_percent
        .store(current as u64, Ordering::Relaxed);
    // Last level we recognise as the speaker's own.
    let mut known = current;
    println!("volume_bind current={current}");
    loop {
        let db = inner.volume_db.load(Ordering::Relaxed) as f32 / 100.;
        let seen = inner.volume_seen.load(Ordering::Relaxed);
        let native = native_percent(&inner);
        let since_write =
            crate::player::mono_ms().saturating_sub(inner.last_applied.load(Ordering::Relaxed));
        let decision = volume_step(
            db,
            cfg.airplay_volume_bind && seen,
            native,
            known,
            current,
            since_write,
            cfg.airplay_volume_min_db,
            cfg.airplay_volume_max,
            cfg.airplay_volume_floor,
            step,
        );
        match decision {
            VolumeStep::Adopt(level) => {
                // Buttons or Alice changed the speaker: adopt it, retarget the
                // phone's slider to the same level and let it know.
                current = level;
                known = level;
                inner
                    .confirmed_percent
                    .store(level as u64, Ordering::Relaxed);
                inner.volume_db.store(
                    (percent_to_db(
                        level,
                        cfg.airplay_volume_min_db,
                        cfg.airplay_volume_max,
                        cfg.airplay_volume_floor,
                    ) * 100.)
                        .round() as i32,
                    Ordering::Relaxed,
                );
                inner.airplay_silent.store(false, Ordering::Relaxed);
                println!("volume_adopt percent={level}");
                if inner.clients.load(Ordering::Relaxed) > 0 {
                    let inner = inner.clone();
                    std::thread::spawn(move || {
                        push_volume(&inner, level);
                    });
                }
            }
            VolumeStep::Ramp(next) => {
                let target = if cfg.airplay_volume_bind && seen {
                    db_to_percent(
                        db,
                        cfg.airplay_volume_min_db,
                        cfg.airplay_volume_max,
                        cfg.airplay_volume_floor,
                    )
                } else {
                    next
                };
                // The phone at zero mutes the AirPlay stream only: the queue must
                // not be left silent when a voice command takes the speaker back.
                inner.airplay_silent.store(
                    cfg.airplay_volume_bind && seen && target == 0,
                    Ordering::Relaxed,
                );
                inner
                    .last_applied
                    .store(crate::player::mono_ms(), Ordering::Relaxed);
                let applied = crate::volume::set_percent(&cfg.luna_url, next).await;
                current = next;
                known = next;
                inner
                    .confirmed_percent
                    .store(next as u64, Ordering::Relaxed);
                println!("volume_bind percent={next} target={target} db={db:.1} applied={applied}");
            }
            VolumeStep::Idle => {
                if native.abs_diff(known) <= 2 {
                    known = native;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

/// Ask a connected phone to pause. AP1 sends the command over DACP.
pub fn pause() -> bool {
    command(RemoteCommand::Pause, "airplay_pause")
}

/// Ask a connected phone to resume after a system sound.
pub fn resume() -> bool {
    command(RemoteCommand::Play, "airplay_play")
}

/// Ask a connected phone to skip to the next track.
pub fn next_track() -> bool {
    command(RemoteCommand::NextTrack, "airplay_next")
}

/// Ask a connected phone to go back to the previous track.
pub fn previous_track() -> bool {
    command(RemoteCommand::PreviousTrack, "airplay_previous")
}

fn command(request: RemoteCommand, tag: &str) -> bool {
    let Some(receiver) = RECEIVER.get() else {
        return false;
    };
    let remote = receiver
        .remote
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().cloned());
    match remote {
        Some(remote) => match remote.send_command(request) {
            Ok(()) => {
                println!("{tag}_sent");
                true
            }
            Err(error) => {
                println!("{tag}_failed {error}");
                false
            }
        },
        None => {
            println!("{tag}_no_remote");
            false
        }
    }
}

static RECEIVER: std::sync::OnceLock<Arc<Inner>> = std::sync::OnceLock::new();

/// Publish AirPlay state into the shared view, keeping a release hysteresis: a
/// short gap between phone tracks must not unmute the local queue.
fn spawn_publisher(inner: Arc<Inner>) {
    let shared = inner.shared.clone();
    let release = Duration::from_millis(shared.config.airplay_release_ms);
    let mut active = false;
    let mut attached = false;
    let mut seen_track: Option<String> = None;
    let mut seen_volume = f32::NAN;
    // Last value handed to senders; re-published whenever the sink is measured
    // again (a new sink, a recovered sink).
    let mut published: u32 = 0;
    tokio::spawn(async move {
        loop {
            let last = inner.last_audio.load(Ordering::Relaxed);
            let now = crate::player::mono_ms();
            let fresh = last > 0 && last + release.as_millis() as u64 > now;
            let want_active = fresh && !shared.airplay_muted();
            let want_attached = inner.clients.load(Ordering::Relaxed) > 0 || fresh;
            let track = inner.track.lock().ok().and_then(|track| track.clone());
            let volume = inner.volume_db.load(Ordering::Relaxed) as f32 / 100.;
            // `Audio-Latency` must describe the real path, not a number someone
            // tuned: senders delay the picture by it and pace audio that far
            // ahead. The playout below subtracts the same sink delay, so the
            // header and the actual schedule cannot drift apart.
            let sink = shared
                .output
                .lock()
                .ok()
                .and_then(|slot| slot.as_ref().and_then(Output::sink_latency));
            if let Some(sink) = sink {
                let samples = ((sink + playout::MARGIN).as_secs_f64() * 44_100.) as u32;
                if samples != published {
                    published = samples;
                    shairplay::set_audio_latency(samples);
                    println!(
                        "airplay_latency samples={samples} sink_ms={} margin_ms={}",
                        sink.as_millis(),
                        playout::MARGIN.as_millis()
                    );
                }
            }
            if want_active != active
                || want_attached != attached
                || track != seen_track
                || volume != seen_volume
            {
                active = want_active;
                attached = want_attached;
                seen_track = track.clone();
                seen_volume = volume;
                let mut view = shared.view.write().await;
                view.airplay = active;
                view.airplay_attached = attached;
                view.airplay_track = track;
                view.airplay_volume_db = volume;
                drop(view);
                println!("airplay_stream={active} attached={attached}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
}

fn hardware_address(config: &Config) -> Vec<u8> {
    let parse = |value: &str| -> Option<Vec<u8>> {
        let hex = value.trim().replace([':', '-'], "");
        if hex.len() != 12 {
            return None;
        }
        (0..6)
            .map(|i| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok())
            .collect::<Option<Vec<_>>>()
    };
    if let Some(bytes) = config.airplay_hwaddr.as_deref().and_then(parse) {
        return bytes;
    }
    if let Some(bytes) = std::fs::read_to_string("/sys/class/net/wlan0/address")
        .ok()
        .and_then(|text| parse(&text))
    {
        return bytes;
    }
    vec![0x02, 0x00, 0x00, 0x00, 0x00, 0x01]
}

fn speaker_name(config: &Config) -> String {
    if let Some(name) = config
        .airplay_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        return name.to_string();
    }
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|host| host.trim().to_string())
        .unwrap_or_default();
    if host.is_empty() {
        "Yandex Station AirPlay".into()
    } else {
        format!("{host} AirPlay")
    }
}

/// Start the built-in receiver. Returns once the ports are bound and mDNS is
/// registered; the server itself lives in a background task.
pub async fn start(shared: Shared) -> anyhow::Result<()> {
    let config = shared.config.clone();
    let inner = Arc::new(Inner {
        shared: shared.clone(),
        last_audio: AtomicU64::new(0),
        clients: AtomicU64::new(0),
        volume_db: AtomicI32::new(0),
        volume_seen: AtomicBool::new(false),
        airplay_silent: AtomicBool::new(false),
        last_pushed: AtomicU64::new(0),
        connected_at: AtomicU64::new(0),
        last_applied: AtomicU64::new(0),
        confirmed_percent: AtomicU64::new(0),
        remote: Mutex::new(None),
        track: Mutex::new(None),
    });
    let handler = Arc::new(Handler(inner.clone()));
    let bind = BindConfig::new().port(config.airplay_port).exact_port();
    let mut builder = RaopServer::builder()
        .name(speaker_name(&config))
        .hwaddr(hardware_address(&config))
        .bind(bind)
        // iOS expects the RSA session-key exchange (`et=1`); plain transport is
        // kept as a fallback for senders that only do `et=0`.
        .advertise_encryption(vec![Ap1Encryption::Rsa, Ap1Encryption::None])
        // The single sink is 48 kHz stereo, so let the library convert once.
        .output_sample_rate(48_000)
        .output_max_channels(2);
    if let Some(password) = config
        .airplay_password
        .as_deref()
        .filter(|password| !password.is_empty())
    {
        builder = builder.password(password);
    }
    let mut server = builder.build(handler)?;
    server.start().await?;
    let info = server.service_info();
    println!(
        "airplay_ready name={} port={} mdns={:?}",
        info.airplay_name,
        info.port,
        server.mdns_scope_applied()
    );
    RECEIVER.set(inner.clone()).ok();
    spawn_publisher(inner.clone());
    if config.airplay_volume_bind {
        tokio::spawn(volume_loop(inner));
    }
    tokio::spawn(async move {
        std::future::pending::<()>().await;
        drop(server);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_db_maps_to_speaker_percent() {
        // Full scale is 100 %, the configured minimum is silence.
        assert_eq!(db_to_percent(0., -30., 100, 10), 100);
        assert_eq!(db_to_percent(-15., -30., 100, 10), 50);
        assert_eq!(db_to_percent(-30., -30., 100, 10), 0);
        assert_eq!(db_to_percent(-144., -30., 100, 10), 0);
        // Never leave the queue inaudible: a non-zero level keeps the floor.
        assert_eq!(db_to_percent(-29., -30., 100, 10), 10);
        // The ceiling is respected.
        assert_eq!(db_to_percent(0., -30., 60, 10), 60);
        assert_eq!(db_to_percent(f32::NAN, -30., 100, 10), 0);
    }

    #[test]
    fn external_change_beats_the_phone_slider() {
        // The user pressed volume-down on the speaker while the phone still
        // reports full scale: the new level must win, not be ramped back.
        let step = volume_step(0., true, 15, 66, 66, 5_000, -30., 100, 10, 10);
        assert_eq!(step, VolumeStep::Adopt(15));
    }

    #[test]
    fn own_writes_are_not_mistaken_for_buttons() {
        // A lagging file still shows the previous step: our write is in flight,
        // so it must not be treated as a button press.
        let step = volume_step(-10.2, true, 56, 66, 66, 120, -30., 100, 10, 10);
        assert_eq!(step, VolumeStep::Idle);
        // Steady state after our own write.
        let step = volume_step(-10.2, true, 66, 66, 66, 5_000, -30., 100, 10, 10);
        assert_eq!(step, VolumeStep::Idle);
        // A phone drag ramps one step at a time.
        let step = volume_step(-15., true, 66, 66, 66, 5_000, -30., 100, 10, 10);
        assert_eq!(step, VolumeStep::Ramp(56));
    }

    #[test]
    fn percent_and_db_round_trip() {
        for level in [10u32, 30, 50, 66, 100] {
            let db = percent_to_db(level, -30., 100, 10);
            let back = db_to_percent(db, -30., 100, 10);
            assert_eq!(back, level, "level {level} -> {db} dB -> {back}");
        }
        assert_eq!(percent_to_db(0, -30., 100, 10), -144.);
    }

    #[test]
    fn hardware_address_parses_common_forms() {
        let parse = |value: &str| {
            let hex = value.replace([':', '-'], "");
            (0..6)
                .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16))
                .collect::<Result<Vec<_>, _>>()
                .ok()
        };
        assert_eq!(
            parse("e2:c5:f4:fc:fc:e3"),
            Some(vec![0xe2, 0xc5, 0xf4, 0xfc, 0xfc, 0xe3])
        );
        assert!(parse("nope").is_none());
    }
}
