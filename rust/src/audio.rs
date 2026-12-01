//! One long-lived ALSA client for everything the plugin plays.
//!
//! The firmware mixes through a shared `dmix`, and that mixer is fragile: every
//! extra client and every killed client can leave it wedged, which used to mute
//! the whole speaker (Alice included). So the plugin keeps exactly one `aplay`
//! alive for its whole lifetime and feeds it both the music queue and AirPlay.
//! Pausing stops the decoder, not the sink; AirPlay writes into the same pipe.
use crate::{config::Config, volume::Volume};
use anyhow::{anyhow, ensure, Result};
use std::{
    io::{Read, Write},
    path::Path,
    process::{Child, Command as StdCommand, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{sync_channel, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{process::Command, sync::watch};

/// 10 ms of silence at 48 kHz stereo, written when nothing else is playing so
/// `aplay` never underruns and the shared dmix keeps its server.
const SILENCE: [u8; 1920] = [0u8; 1920];

/// Frames per second of the single sink (`aplay` is started with `-r 48000`).
pub const SINK_RATE: u32 = 48_000;

/// Bytes one stereo S16 frame occupies.
pub const FRAME_BYTES: usize = 4;

/// Frames in one [`SILENCE`] chunk (10 ms at 48 kHz stereo).
const SILENCE_FRAMES: u64 = (SILENCE.len() / FRAME_BYTES) as u64;

/// ALSA status of the playback substream behind `dmix`: its `hw_ptr` is the
/// number of frames the hardware has actually played since the stream started.
const SINK_STATUS: &str = "/proc/asound/card0/pcm0p/sub0/status";

/// Frames the hardware played since the stream started.
fn read_hw_ptr() -> Option<u32> {
    let text = std::fs::read_to_string(SINK_STATUS).ok()?;
    text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("hw_ptr")?;
        rest.split(':').nth(1)?.trim().parse().ok()
    })
}

/// Frame counters that make the sink's own delay measurable instead of assumed.
///
/// Everything between "the plugin hands audio over" and "the speaker plays it"
/// is queued somewhere: our channel, the kernel pipe into `aplay`, the `dmix`
/// ring, the hardware buffer. Every queued frame was counted on the way in
/// ([`submitted`](Self::submitted), [`written`](Self::written)) and the hardware
/// tells us how many it consumed, so their difference *is* the delay — no
/// timing heuristics, no guessing what `aplay` managed to buffer.
#[derive(Default)]
struct Meters {
    /// Frames written into the `aplay` pipe, silence included.
    written: AtomicU64,
    /// Frames handed to the sink channel by producers.
    submitted: AtomicU64,
    /// Frames the sink thread took out of the channel.
    consumed: AtomicU64,
    /// `hw_ptr` read before the first write; `u64::MAX` until then.
    origin: AtomicU64,
    /// Published delay from hand-over to audible, in microseconds.
    delay_us: AtomicU64,
}

impl Meters {
    /// Frames still waiting between the producers and the speaker.
    fn buffered(&self) -> Option<u64> {
        let origin = self.origin.load(Ordering::Relaxed);
        if origin == u64::MAX {
            return None;
        }
        let hw = read_hw_ptr()?;
        let played = u64::from(hw.wrapping_sub(origin as u32));
        let queued = self.written.load(Ordering::Relaxed)
            + self
                .submitted
                .load(Ordering::Relaxed)
                .saturating_sub(self.consumed.load(Ordering::Relaxed));
        queued.checked_sub(played)
    }

    fn delay(&self) -> Option<Duration> {
        let frames = self.buffered()?;
        let millis = frames * 1000 / u64::from(SINK_RATE);
        // A real sink queues a few milliseconds at least; anything beyond 1.5 s
        // is a counter that ran away (a restarted stream, another client).
        (5..=1_500)
            .contains(&millis)
            .then(|| Duration::from_millis(millis))
    }

    fn publish(&self, delay: Duration) {
        self.delay_us
            .store(delay.as_micros() as u64, Ordering::Relaxed);
    }
}

/// A block of PCM tagged with the source that produced it.
///
/// The sink must never mix the two: when AirPlay starts, the queue usually still
/// has a second of audio buffered, and playing that on top of the phone is heard
/// as stuttering at the handover.
enum Block {
    Queue(Vec<u8>),
    Air(Vec<u8>),
}

/// Handle to the single sink, cloneable and safe to write from any thread.
#[derive(Clone)]
pub struct Output {
    tx: SyncSender<Block>,
    meters: Arc<Meters>,
}

impl Output {
    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        self.submit(Block::Queue(bytes.to_vec()))
    }
    /// AirPlay writes under the same lock: the sink plays one source at a time.
    pub fn write_air(&self, bytes: &[u8]) -> std::io::Result<()> {
        self.submit(Block::Air(bytes.to_vec()))
    }
    fn submit(&self, block: Block) -> std::io::Result<()> {
        let frames = match &block {
            Block::Queue(bytes) | Block::Air(bytes) => (bytes.len() / FRAME_BYTES) as u64,
        };
        self.tx
            .send(block)
            .map_err(|_| std::io::Error::other("audio sink is closed"))?;
        self.meters.submitted.fetch_add(frames, Ordering::Relaxed);
        Ok(())
    }
    /// Delay between handing a sample to the sink and hearing it.
    ///
    /// Everything queued in the kernel pipe, in `aplay` and in the firmware
    /// `dmix` ring holds the sound back by this much; a receiver that wants the
    /// audio to leave the speaker at a given moment has to hand it over this
    /// much earlier. `None` until the sink has measured itself.
    pub fn sink_latency(&self) -> Option<Duration> {
        match self.meters.delay_us.load(Ordering::Relaxed) {
            0 => None,
            micros => Some(Duration::from_micros(micros)),
        }
    }
}

struct Sink {
    child: Child,
    output: Output,
}

pub struct Audio {
    decoder: Option<Child>,
    sink: Option<Sink>,
    pump: Option<std::thread::JoinHandle<()>>,
    pump_done: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    base: f64,
    hold: watch::Sender<bool>,
    held: Arc<AtomicBool>,
    /// Set the moment the phone starts streaming, so the queue stops feeding the
    /// sink immediately instead of after the next status tick.
    hold_now: Arc<AtomicBool>,
    /// Independent of the player tick: a catalog lookup can occupy the actor
    /// while an external sender takes the speaker. Freeze its decoder as well.
    pub(crate) station_hold: Arc<AtomicBool>,
    /// Alice's short duck and the shared system-duck deadline. The make-up
    /// gain is skipped while either is active, otherwise it would cancel the
    /// duck and Alice's voice would be buried under full-level music.
    duck: Option<watch::Receiver<Option<Instant>>>,
    system_duck: Option<Arc<AtomicU64>>,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            decoder: None,
            sink: None,
            pump: None,
            pump_done: Arc::new(AtomicBool::new(false)),
            frames: Arc::new(AtomicU64::new(0)),
            base: 0.,
            hold: watch::channel(false).0,
            held: Arc::new(AtomicBool::new(false)),
            station_hold: Arc::new(AtomicBool::new(false)),
            hold_now: Arc::new(AtomicBool::new(false)),
            duck: None,
            system_duck: None,
        }
    }
}

/// Clear the shared dmix segments when nobody is attached. A client that was
/// killed leaves them behind, and the next opener then blocks on a dead server
/// for seconds; clearing them first makes the first open start immediately.
///
/// The check matters more than the cleanup: removing segments that another
/// process still uses wedges the whole system mixer, so it only happens when the
/// attach count is zero.
pub async fn clear_stale_dmix(key: u32) {
    let head = format!("0x{key:08x}");
    for attempt in 0..3 {
        let Ok(output) = Command::new("ipcs").arg("-m").output().await else {
            return;
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let mut present = false;
        let mut attached = false;
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 6 || fields[0] != head {
                continue;
            }
            present = true;
            attached |= fields[5].parse::<u32>().unwrap_or(0) > 0;
        }
        if !present {
            return;
        }
        if !attached {
            let script = format!(
                "ipcrm -M {key} 2>/dev/null; ipcrm -M {next} 2>/dev/null; \
                 ipcrm -S {key} 2>/dev/null; true",
                next = key + 1
            );
            let _ = Command::new("sh").arg("-c").arg(script).status().await;
            return;
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
}

pub fn volume_gain(volume: Option<f64>, limit: f64) -> f64 {
    let Some(v) = volume.filter(|v| v.is_finite()) else {
        return 0.;
    };
    // The shared ALSA Master already applies the native level. Applying it
    // here again squares the attenuation. Only enforce an optional ceiling.
    let v = v.clamp(0., 1.);
    let limit = limit.clamp(0., 1.);
    if v == 0. || limit == 0. {
        0.
    } else {
        (limit / v).min(1.)
    }
}

fn attenuate(pcm: &mut [u8], gain: f64) {
    for sample in pcm.as_chunks_mut::<2>().0 {
        let x = i16::from_le_bytes([sample[0], sample[1]]);
        sample.copy_from_slice(&((x as f64 * gain).round() as i16).to_le_bytes());
    }
}

/// Make-up gain with a soft knee at -2 dBFS. The station's volume beep does
/// not pass through our equalizer/preamp, so raw music was ~12 dB quieter
/// than the system sounds. Raising the level without a limiter would clip
/// the EQ's boosted bass, hence the soft knee: below 0.8 it is linear, above
/// it saturates smoothly instead of wrapping the i16.
fn apply_makeup(pcm: &mut [u8], gain: f64) {
    if gain <= 1.0 {
        return;
    }
    for sample in pcm.as_chunks_mut::<2>().0 {
        let x = i16::from_le_bytes([sample[0], sample[1]]) as f64 / 32768. * gain;
        let magnitude = x.abs();
        let y = if magnitude <= 0.8 {
            x
        } else {
            let sign = if x < 0. { -1. } else { 1. };
            sign * (0.8 + 0.2 * ((magnitude - 0.8) / 0.2).tanh())
        };
        sample.copy_from_slice(&((y * 32767.).round() as i16).to_le_bytes());
    }
}

/// Shrink the kernel pipe that feeds `aplay`.
///
/// Rust creates a 64 KiB pipe; every byte waiting in it is audio that was handed
/// over but cannot be heard yet — 340 ms of pure delay at 48 kHz stereo. 8 KiB
/// (43 ms) still rides out scheduling hiccups on this SoC and takes almost a
/// third of a second off the end-to-end latency, which AirPlay then no longer has
/// to report as its own.
///
/// The remaining headroom matters beyond latency: senders hand audio over only a
/// little ahead of the moment it must be heard (an iPhone video app used ~120 ms
/// in the field), and a receiver whose own chain is slower than that can never
/// place the sound on the sender's timeline — it is late by the difference.
fn shrink_pipe(stdin: &std::process::ChildStdin) {
    use std::os::unix::io::AsRawFd;
    const WANT: i32 = 8 * 1024;
    // SAFETY: the descriptor belongs to `stdin` and stays open for the call;
    // F_SETPIPE_SZ only resizes the buffer of that anonymous pipe.
    let result = unsafe { libc::fcntl(stdin.as_raw_fd(), libc::F_SETPIPE_SZ, WANT) };
    if result < 0 {
        println!("audio_sink_pipe=unchanged");
    } else {
        println!("audio_sink_pipe={result}");
    }
}

/// Fill the sink until it stops taking audio, and report what is left in it.
///
/// The sink is handed silence (nothing is audible: it is silent anyway until
/// something plays) and the counters say how much of it is still queued. Once
/// the queued amount stops growing, the chain is full and that amount *is* the
/// delay between handing audio over and hearing it. If the hardware playhead is
/// unavailable, fall back to timing: writing `ms` of audio then takes
/// `ms - delay`, which is the same quantity, only noisier.
fn probe_sink_latency(stdin: &mut std::process::ChildStdin, meters: &Meters) -> Duration {
    const LIMIT_MS: u64 = 2_000;
    const SETTLE_CHUNKS: u32 = 5;
    let start = Instant::now();
    let mut written_ms = 0u64;
    let mut best = 0u64;
    let mut settled = 0u32;
    while written_ms < LIMIT_MS {
        if stdin.write_all(&SILENCE).is_err() {
            return Duration::ZERO;
        }
        written_ms += 10;
        meters.written.fetch_add(SILENCE_FRAMES, Ordering::Relaxed);
        if let Some(frames) = meters.buffered() {
            if frames > best {
                best = frames;
                settled = 0;
            } else {
                settled += 1;
            }
            if settled >= SETTLE_CHUNKS {
                let millis = best * 1000 / u64::from(SINK_RATE);
                if (5..=1_500).contains(&millis) {
                    return Duration::from_millis(millis);
                }
                break;
            }
        }
    }
    // Timing fallback: whatever was accepted beyond real time is still queued.
    let elapsed = start.elapsed().as_millis() as u64;
    let millis = written_ms
        .saturating_sub(elapsed)
        .max(best * 1000 / u64::from(SINK_RATE));
    if millis >= 5 {
        Duration::from_millis(millis.min(1_500))
    } else {
        Duration::ZERO
    }
}

impl Audio {
    pub fn position(&self) -> f64 {
        self.base + self.frames.load(Ordering::Relaxed) as f64 / 48000.
    }
    /// True while the queue has a decoder attached: playing or muted in place.
    pub fn active(&self) -> bool {
        self.decoder.is_some()
    }
    /// Mute the queue in place for AirPlay; the decoder stays, the position stops.
    pub fn set_hold(&self, on: bool) {
        self.held.store(on, Ordering::Relaxed);
        self.hold.send_replace(on);
    }
    /// Share the instant AirPlay flag with the sink feeder.
    pub fn share_please_hold(&mut self, flag: Arc<AtomicBool>) {
        self.hold_now = flag;
    }
    pub fn share_duck(
        &mut self,
        duck: watch::Receiver<Option<Instant>>,
        system_duck: Arc<AtomicU64>,
    ) {
        self.duck = Some(duck);
        self.system_duck = Some(system_duck);
    }
    pub fn held(&self) -> bool {
        self.held.load(Ordering::Relaxed)
    }
    /// True while the shared sink process is alive.
    pub fn sink_alive(&mut self) -> bool {
        match &mut self.sink {
            Some(sink) => !matches!(sink.child.try_wait(), Ok(Some(_)) | Err(_)),
            None => false,
        }
    }
    /// Spawn the sink if needed and return a handle for other producers.
    pub fn open(&mut self, c: &Config) -> Result<Output> {
        if self.sink_alive() {
            if let Some(sink) = &self.sink {
                return Ok(sink.output.clone());
            }
        }
        if let Some(mut old) = self.sink.take() {
            let _ = old.child.kill();
            let _ = old.child.wait();
        }
        let mut child = StdCommand::new(&c.aplay)
            .args([
                "-q",
                "-D",
                &c.pcm,
                "-f",
                "S16_LE",
                "-c",
                "2",
                "-r",
                "48000",
                "-t",
                "raw",
                // Two 20 ms periods of the firmware `dmix`: the smallest ring
                // ALSA accepts here, and all the cushion this path needs — every
                // millisecond of it is latency the sound pays for.
                "--buffer-time=40000",
            ])
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("LD_PRELOAD")
            .env_remove("ALSA_CONFIG_PATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("Missing PCM output"))?;
        shrink_pipe(&stdin);
        let (tx, rx) = sync_channel::<Block>(2);
        let meters = Arc::new(Meters::default());
        // Pin the playhead before the sink writes a single frame: everything it
        // plays afterwards is counted from here.
        if let Some(hw) = read_hw_ptr() {
            meters.origin.store(u64::from(hw), Ordering::Relaxed);
        }
        let hold_rx = self.hold.subscribe();
        let hold_now = self.hold_now.clone();
        let station_hold = self.station_hold.clone();
        let mut equalizer = crate::equalizer::Runtime::new(
            c.equalizer_config.clone(),
            c.equalizer_enabled,
            c.equalizer_preamp_db,
        );
        let makeup = 10f64.powf(c.content_gain_db as f64 / 20.);
        let duck = self.duck.clone();
        let system_duck = self.system_duck.clone();
        let passthrough = c.audio_passthrough;
        // A single writer owns the pipe: it feeds real blocks when a producer
        // sent one and silence otherwise, so the sink never exits on underrun.
        let sink_meters = meters.clone();
        std::thread::Builder::new()
            .name("sink-out".into())
            .spawn(move || {
                let mut stdin = stdin;
                // Measure the sink before feeding it anything else: the result
                // tells AirPlay how much earlier than the desired moment it has
                // to hand audio over.
                let delay = probe_sink_latency(&mut stdin, &sink_meters);
                sink_meters.publish(delay);
                println!(
                    "audio_sink_latency_ms={} frames={:?}",
                    delay.as_millis(),
                    sink_meters.buffered()
                );
                let mut emit = |block: Option<Vec<u8>>| -> bool {
                    let Some(mut bytes) = block else {
                        if stdin.write_all(&SILENCE).is_err() {
                            return false;
                        }
                        sink_meters
                            .written
                            .fetch_add(SILENCE_FRAMES, Ordering::Relaxed);
                        return true;
                    };
                    if !passthrough {
                        equalizer.process(&mut bytes);
                        let ducked = duck.as_ref().is_some_and(|watch| {
                            watch.borrow().is_some_and(|until| until > Instant::now())
                        }) || system_duck.as_ref().is_some_and(|until| {
                            until.load(Ordering::Relaxed) > crate::player::mono_ms()
                        });
                        if !ducked {
                            apply_makeup(&mut bytes, makeup);
                        }
                    }
                    sink_meters
                        .consumed
                        .fetch_add((bytes.len() / FRAME_BYTES) as u64, Ordering::Relaxed);
                    if stdin.write_all(&bytes).is_err() {
                        return false;
                    }
                    sink_meters
                        .written
                        .fetch_add((bytes.len() / FRAME_BYTES) as u64, Ordering::Relaxed);
                    true
                };
                loop {
                    let held = *hold_rx.borrow()
                        || hold_now.load(Ordering::Relaxed)
                        || station_hold.load(Ordering::Relaxed);
                    match rx.recv_timeout(Duration::from_millis(5)) {
                        Ok(Block::Queue(_)) if held => {
                            // Keep aplay's ring alive while another source owns
                            // the speaker. Dropping the block without writing
                            // anything makes aplay underrun and restart.
                            if !emit(None) {
                                break;
                            }
                        }
                        Ok(Block::Air(_)) if !held => continue,
                        Ok(Block::Queue(bytes)) => {
                            if !emit(Some(bytes)) {
                                break;
                            }
                        }
                        Ok(Block::Air(bytes)) => {
                            if !emit(Some(bytes)) {
                                break;
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            if !emit(None) {
                                break;
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                let _ = stdin.flush();
            })
            .map_err(|error| anyhow!("audio sink thread: {error}"))?;
        println!("audio_sink_open pcm={}", c.pcm);
        let output = Output {
            tx,
            meters: meters.clone(),
        };
        // The probe runs while the chain is still cold; once `aplay` and `dmix`
        // have settled, sample the real occupancy again and adopt it — a value
        // taken from a settled chain is the honest one.
        let settled = meters.clone();
        std::thread::Builder::new()
            .name("sink-settled".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(2_000));
                let Some(delay) = settled.delay() else { return };
                let probe = settled.delay_us.load(Ordering::Relaxed);
                let settled_us = delay.as_micros() as u64;
                // Refuse a reading far away from the probe: it would mean
                // another client played into the same `dmix` meanwhile.
                let plausible =
                    probe == 0 || (settled_us * 2 > probe && settled_us < probe * 3 / 2);
                if plausible && settled_us != probe {
                    settled.publish(delay);
                    println!(
                        "audio_sink_settled_ms={} probe_ms={}",
                        delay.as_millis(),
                        probe / 1000
                    );
                }
            })
            .ok();
        self.sink = Some(Sink {
            child,
            output: output.clone(),
        });
        Ok(output)
    }
    pub fn stop(&mut self) -> f64 {
        let position = self.position();
        self.pump_done.store(true, Ordering::Relaxed);
        self.set_hold(false);
        if let Some(decoder) = &mut self.decoder {
            let _ = decoder.kill();
            let _ = decoder.wait();
        }
        self.decoder = None;
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        self.base = position;
        self.frames.store(0, Ordering::Relaxed);
        position
    }
    pub fn output(&self) -> Option<Output> {
        self.sink.as_ref().map(|sink| sink.output.clone())
    }
    pub fn start(
        &mut self,
        file: &Path,
        position: f64,
        c: &Config,
        volume: Volume,
        duck: watch::Receiver<Option<Instant>>,
        system_duck: Arc<AtomicU64>,
    ) -> Result<()> {
        self.stop();
        let output = self.open(c)?;
        self.base = position.max(0.);
        self.frames.store(0, Ordering::Relaxed);
        let mut decoder = StdCommand::new(&c.ffmpeg);
        decoder
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-ss",
                &self.base.to_string(),
                "-i",
            ])
            .arg(file)
            .args(["-vn", "-f", "s16le", "-ac", "2", "-ar", "48000", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = decoder.spawn()?;
        let mut input = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("Missing PCM input"))?;
        let frames = self.frames.clone();
        let done = self.pump_done.clone();
        done.store(false, Ordering::Relaxed);
        self.decoder = Some(child);
        let limit = c.audio_volume_limit;
        let duck_gain = (c.system_duck_percent.min(100) as f64) / 100.;
        let queue_gain = 10f64.powf(c.queue_gain_db as f64 / 20.);
        let passthrough = c.audio_passthrough;
        let hold = self.hold.subscribe();
        let station_hold = self.station_hold.clone();
        self.pump = Some(std::thread::Builder::new().name("queue-out".into()).spawn(
            move || {
                let mut pcm = [0u8; 8192];
                let mut retained = 0usize;
                let mut fade = 1.0f64;
                while !done.load(Ordering::Relaxed) {
                    let held = *hold.borrow() || station_hold.load(Ordering::Relaxed);
                    if held {
                        // Another producer (AirPlay) owns the sink now: keep the
                        // decoder pipe full and the position frozen.
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    let n = input.read(&mut pcm[retained..]).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    let length = retained + n;
                    let complete = length / 4 * 4;
                    let tail = pcm[complete..length].to_vec();
                    if !passthrough {
                        fade = (fade + 0.25).min(1.);
                        let mut gain =
                            volume_gain(volume.snapshot()["volume"].as_f64(), limit) * fade;
                        let mut factor = 1.0f64;
                        if duck.borrow().is_some_and(|until| until > Instant::now()) {
                            factor = factor.min(0.25);
                        }
                        if system_duck.load(Ordering::Relaxed) > crate::player::mono_ms() {
                            factor = factor.min(duck_gain);
                        }
                        gain *= factor;
                        // Apple Music masters are usually quieter than the phone's
                        // AirPlay output. This gain applies only to the queue and
                        // leaves AirPlay untouched.
                        gain *= queue_gain;
                        attenuate(&mut pcm[..complete], gain);
                    }
                    if output.write(&pcm[..complete]).is_err() {
                        break;
                    }
                    frames.fetch_add((complete / 4) as u64, Ordering::Relaxed);
                    retained = tail.len();
                    pcm[..retained].copy_from_slice(&tail);
                }
                done.store(true, Ordering::Relaxed);
            },
        )?);
        Ok(())
    }
    /// True once the decoder reached its end and the last block was written.
    pub fn finished(&mut self) -> Result<bool> {
        if !self.pump_done.load(Ordering::Relaxed) {
            return Ok(false);
        }
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        if let Some(mut decoder) = self.decoder.take() {
            let status = decoder.wait()?;
            ensure!(
                status.success(),
                "Локальный аудиопоток завершился с ошибкой."
            );
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volume::Volume;
    use serde_json::json;

    fn config(dir: &Path) -> Config {
        serde_json::from_value(json!({
            "apple_app_token":"fixture","apple_user_token":"fixture",
            "agent_token":"fixture","ffmpeg":dir.join("decoder"),
            "aplay":dir.join("sink"), "content_gain_db":0.0,
            "audio_passthrough":false
        }))
        .unwrap()
    }

    fn script(dir: &Path, name: &str, body: &str) {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn sine(freq: f64, frames: usize, amplitude: f64) -> Vec<u8> {
        let mut pcm = Vec::with_capacity(frames * 4);
        for index in 0..frames {
            let value = (amplitude
                * (2. * std::f64::consts::PI * freq * index as f64 / 48_000.).sin()
                * 32767.) as i16;
            pcm.extend_from_slice(&value.to_le_bytes());
            pcm.extend_from_slice(&value.to_le_bytes());
        }
        pcm
    }

    fn rms(pcm: &[u8]) -> f64 {
        let mut sum = 0f64;
        let mut count = 0usize;
        for frame in pcm.chunks_exact(4) {
            let left = i16::from_le_bytes([frame[0], frame[1]]) as f64;
            let right = i16::from_le_bytes([frame[2], frame[3]]) as f64;
            sum += left * left + right * right;
            count += 2;
        }
        (sum / count as f64).sqrt()
    }

    fn fixture(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The sink measures its own latency by feeding silence through the pipe
    /// before anything plays, so a recorded sink stream starts with zeros.
    /// Drop them (aligned to whole frames) to compare the real payload.
    fn skip_probe_silence(pcm: &[u8]) -> &[u8] {
        let start = pcm.iter().position(|byte| *byte != 0).unwrap_or(pcm.len());
        &pcm[start / FRAME_BYTES * FRAME_BYTES..]
    }

    #[test]
    fn external_receiver_freezes_decoder_during_lookup_and_stop_does_not_wait_for_idle() {
        let dir = fixture("apple-station-hold");
        script(&dir, "decoder", "exec cat /dev/zero");
        script(&dir, "sink", "exec cat >/dev/null");
        let mut audio = Audio::default();
        audio.station_hold.store(true, Ordering::Relaxed);
        let (_tx, duck) = watch::channel(None);
        audio
            .start(
                &dir.join("unused"),
                7.0,
                &config(&dir),
                Volume::fixture(),
                duck,
                Arc::default(),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(audio.position(), 7.0);
        assert_eq!(audio.stop(), 7.0);
        assert!(!audio.active());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn unavailable_volume_is_silent() {
        assert_eq!(volume_gain(None, 1.), 0.);
        assert_eq!(volume_gain(Some(f64::NAN), 1.), 0.);
    }
    #[test]
    fn native_mixer_level_is_applied_once_and_ceiling_still_works() {
        for level in [0.05, 0.1, 0.5, 1.] {
            assert_eq!(volume_gain(Some(level), 1.), 1.);
        }
        assert_eq!(volume_gain(Some(1.), 0.1), 0.1);
        assert_eq!(volume_gain(Some(0.2), 0.1), 0.5);
        assert_eq!(volume_gain(Some(0.), 1.), 0.);
    }
    #[test]
    fn makeup_gain_limits_peaks_without_touching_silence() {
        let mut pcm = [
            0i16.to_le_bytes(),
            i16::MAX.to_le_bytes(),
            i16::MIN.to_le_bytes(),
        ]
        .concat();
        apply_makeup(&mut pcm, 4.0);
        assert_eq!(&pcm[..2], &[0, 0]);
        let peak = i16::from_le_bytes(pcm[2..4].try_into().unwrap());
        let trough = i16::from_le_bytes(pcm[4..6].try_into().unwrap());
        assert!(peak > 30_000 && peak <= i16::MAX);
        assert!(trough < -30_000 && trough >= i16::MIN + 1);
    }

    #[test]
    fn pcm_gain_preserves_sign_and_silence() {
        let mut pcm = [
            i16::MAX.to_le_bytes(),
            i16::MIN.to_le_bytes(),
            0i16.to_le_bytes(),
        ]
        .concat();
        attenuate(&mut pcm, 0.25);
        assert_eq!(i16::from_le_bytes(pcm[..2].try_into().unwrap()), 8192);
        assert_eq!(i16::from_le_bytes(pcm[2..4].try_into().unwrap()), -8192);
        assert_eq!(&pcm[4..], &[0, 0]);
    }
    #[test]
    fn sink_applies_the_station_equalizer_to_queue_pcm() {
        let dir = fixture("apple-sink-eq-test");
        let equalizer = dir.join("user_config.dat");
        std::fs::write(
            &equalizer,
            br#"{"equalizer":{"enabled":true,"bands":[{"freq":1000,"gain":12,"width":500}]}}"#,
        )
        .unwrap();
        script(&dir, "decoder", "cat \"$0.pcm\"");
        script(&dir, "sink", "exec cat > \"$0.out\"");
        let input = sine(1000., 48_000, 0.1);
        std::fs::write(dir.join("decoder.pcm"), &input).unwrap();
        let c: Config = serde_json::from_value(json!({
            "apple_app_token":"fixture","apple_user_token":"fixture","agent_token":"fixture",
            "ffmpeg":dir.join("decoder"), "aplay":dir.join("sink"),
            "equalizer_enabled":true, "equalizer_config":equalizer, "equalizer_preamp_db":0.0,
            "audio_passthrough":false
        }))
        .unwrap();
        let mut audio = Audio::default();
        let (_duck_tx, duck) = watch::channel(None);
        audio
            .start(
                &dir.join("unused.m4a"),
                0.,
                &c,
                Volume::fixture(),
                duck,
                Arc::new(AtomicU64::new(0)),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !audio.finished().unwrap() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        // `finished` means the decoder ended; the sink may still be draining
        // the last queued block.
        while std::fs::read(dir.join("sink.out"))
            .map(|written| skip_probe_silence(&written).len() < input.len())
            .unwrap_or(true)
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = std::fs::read(dir.join("sink.out")).unwrap();
        let payload = skip_probe_silence(&output);
        assert!(payload.len() >= input.len());
        let ratio = rms(&payload[4096 * 4..input.len()]) / rms(&input[4096 * 4..]);
        assert!(ratio > 2., "equalizer ratio={ratio}");
        audio.stop();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn decoder_end_advances_once_and_pause_keeps_the_sink() {
        let dir = fixture("apple-sink-test");
        script(&dir, "decoder", "printf '\\377\\177\\000\\200'");
        script(&dir, "sink", "exec cat > \"$0.out\"");
        let c = config(&dir);
        let mut audio = Audio::default();
        let (_duck_tx, duck) = watch::channel(None);
        let output = audio.open(&c).unwrap();
        assert!(audio.sink_alive());
        audio
            .start(
                &dir.join("unused.m4a"),
                0.,
                &c,
                Volume::fixture(),
                duck,
                Arc::new(AtomicU64::new(0)),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if audio.finished().unwrap() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(audio.finished().unwrap());
        let _ = output;
        // Pausing must not release the sink: the next track reuses it.
        assert!(audio.sink_alive());
        // The block still has to travel through the sink (which measures itself
        // first), so wait for it rather than assuming it is already there.
        while std::fs::read(dir.join("sink.out"))
            .map(|written| skip_probe_silence(&written).len() < 4)
            .unwrap_or(true)
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let written = std::fs::read(dir.join("sink.out")).unwrap();
        let payload = skip_probe_silence(&written);
        assert_eq!(&payload[..4], &[0xFF, 0x7F, 0x00, 0x80]);
        audio.stop();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
