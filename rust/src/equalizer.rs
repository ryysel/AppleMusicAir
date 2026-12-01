//! The station's five-band equalizer, applied to everything this plugin plays.
//!
//! Quasar applies its equalizer inside its own GStreamer graph
//! (`equalizer-nbands`), so audio written straight to ALSA — our queue and our
//! AirPlay receiver — bypasses it. The smart-home app stores the current bands
//! in `user_config.dat`; this module reads them and runs the same peaking
//! biquads on the single PCM sink, so Apple Music and AirPlay get the same
//! tonal balance as the station's own player.
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

const SAMPLE_RATE: f64 = 48_000.;

/// One biquad in GStreamer's naming: `a*` are input (numerator) coefficients,
/// `b1/b2` are feedback (denominator) coefficients. The denominator's leading
/// coefficient is normalized to 1.
#[derive(Clone, Copy, Debug)]
struct Biquad {
    a0: f32,
    a1: f32,
    a2: f32,
    b1: f32,
    b2: f32,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            a0: 1.,
            a1: 0.,
            a2: 0.,
            b1: 0.,
            b2: 0.,
        }
    }

    /// GStreamer's `setup_peak_filter` from gst-plugins-good.
    fn peak(freq: f64, width: f64, gain_db: f64, rate: f64) -> Self {
        if freq <= 0. || width <= 0. || rate <= 0. || !gain_db.is_finite() {
            return Self::identity();
        }
        let gain = 10f64.powf(gain_db / 40.);
        let omega = if freq / rate >= 0.5 {
            std::f64::consts::PI
        } else {
            2. * std::f64::consts::PI * (freq / rate)
        };
        let bw = if width / rate >= 0.5 {
            std::f64::consts::PI - 0.00000001
        } else {
            2. * std::f64::consts::PI * (width / rate)
        };
        let alpha = (bw / 2.).tan();
        let alpha1 = alpha * gain;
        let alpha2 = alpha / gain;
        let b0 = 1. + alpha2;
        let cos = omega.cos();
        Self {
            a0: ((1. + alpha1) / b0) as f32,
            a1: ((-2. * cos) / b0) as f32,
            a2: ((1. - alpha1) / b0) as f32,
            b1: ((2. * cos) / b0) as f32,
            b2: (-(1. - alpha2) / b0) as f32,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct History {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct BandConfig {
    pub freq: f64,
    #[serde(default)]
    pub gain: f64,
    #[serde(default)]
    pub width: f64,
}

#[derive(Debug, Default, Deserialize)]
struct Settings {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    bands: Vec<BandConfig>,
}

#[derive(Default)]
pub struct Equalizer {
    filters: Vec<Biquad>,
    /// One history per band per channel.
    history: Vec<[History; 2]>,
    preamp: f32,
    active: bool,
}

impl Equalizer {
    pub(crate) fn from_bands(bands: &[BandConfig], preamp: f32) -> Self {
        let mut bands = bands
            .iter()
            .copied()
            .filter(|band| band.freq > 0. && band.width > 0. && band.gain.is_finite())
            .map(|band| BandConfig {
                freq: band.freq.clamp(20., 20_000.),
                width: band.width.clamp(1., 20_000.),
                gain: band.gain.clamp(-24., 12.),
            })
            .collect::<Vec<_>>();
        bands.sort_by(|a, b| a.freq.total_cmp(&b.freq));
        let filters = bands
            .iter()
            .map(|band| Biquad::peak(band.freq, band.width, band.gain, SAMPLE_RATE))
            .collect::<Vec<_>>();
        let active = !filters.is_empty() && bands.iter().any(|band| band.gain.abs() > 0.01);
        Self {
            active,
            history: vec![[History::default(); 2]; filters.len()],
            filters,
            preamp,
        }
    }

    fn summary(&self) -> String {
        format!(
            "bands={} preamp_db={:.1}",
            self.filters.len(),
            if self.preamp > 0. {
                20. * (self.preamp as f64).log10()
            } else {
                -144.
            }
        )
    }

    /// Replace the coefficients but keep the filter history when the band count
    /// is unchanged. Room Correction rewrites `bands` every 30 seconds; zeroing
    /// the history there would click on every update.
    fn update(&mut self, mut next: Equalizer) {
        if self.history.len() == next.history.len() {
            next.history = std::mem::take(&mut self.history);
        }
        *self = next;
    }

    /// Process interleaved stereo S16LE PCM. Both the queue and AirPlay go
    /// through this before the single `aplay`, so the EQ is source-independent.
    pub fn process(&mut self, pcm: &mut [u8]) {
        if !self.active {
            return;
        }
        for frame in pcm.chunks_exact_mut(4) {
            let left = i16::from_le_bytes([frame[0], frame[1]]);
            let right = i16::from_le_bytes([frame[2], frame[3]]);
            let left = self.channel(left, 0);
            let right = self.channel(right, 1);
            frame[..2].copy_from_slice(&left.to_le_bytes());
            frame[2..].copy_from_slice(&right.to_le_bytes());
        }
    }

    fn channel(&mut self, sample: i16, channel: usize) -> i16 {
        let mut value = sample as f32 * self.preamp;
        for (filter, history) in self.filters.iter().zip(self.history.iter_mut()) {
            let history = &mut history[channel];
            let out = filter.a0 * value
                + filter.a1 * history.x1
                + filter.a2 * history.x2
                + filter.b1 * history.y1
                + filter.b2 * history.y2;
            history.x2 = history.x1;
            history.x1 = value;
            history.y2 = history.y1;
            history.y1 = out;
            value = out;
        }
        value.clamp(-32768., 32767.).round() as i16
    }
}

/// Extract the `"equalizer": { … }` object from Quasar's binary-prefixed
/// `user_config.dat` without decoding the rest of the user profile.
fn equalizer_object(bytes: &[u8]) -> Option<&[u8]> {
    const KEY: &[u8] = b"\"equalizer\":";
    let start = bytes.windows(KEY.len()).position(|window| window == KEY)? + KEY.len();
    let mut index = start;
    while bytes
        .get(index)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        index += 1;
    }
    if bytes.get(index) != Some(&b'{') {
        return None;
    }
    let begin = index;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else {
            match byte {
                b'"' => in_string = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&bytes[begin..=index]);
                    }
                }
                _ => {}
            }
        }
        index += 1;
    }
    None
}

fn read(path: &Path, preamp_db: Option<f32>) -> Result<Option<Equalizer>, String> {
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let Some(object) = equalizer_object(&bytes) else {
        return Ok(None);
    };
    let settings: Settings =
        serde_json::from_slice(object).map_err(|error| format!("bad equalizer JSON: {error}"))?;
    if !settings.enabled || settings.bands.is_empty() {
        return Ok(None);
    }
    let max_gain = settings
        .bands
        .iter()
        .map(|band| band.gain)
        .fold(0f64, f64::max);
    // Quasar feeds its equalizer through a preamp volume; the safe, common
    // choice is to compensate the largest boost so a +10 dB band cannot clip.
    // `equalizer_preamp_db` overrides it if the station's own preamp differs.
    let preamp_db = preamp_db
        .map(f64::from)
        .unwrap_or(-max_gain.max(0.));
    let preamp = 10f64.powf(preamp_db / 20.) as f32;
    Ok(Some(Equalizer::from_bands(&settings.bands, preamp)))
}

/// Watches `user_config.dat` and reloads the bands when the app changes them.
pub struct Runtime {
    path: PathBuf,
    enabled: bool,
    preamp_db: Option<f32>,
    current: Equalizer,
    stamp: Option<SystemTime>,
    checked_at: Instant,
    reported_error: bool,
}

impl Runtime {
    pub fn new(path: PathBuf, enabled: bool, preamp_db: Option<f32>) -> Self {
        let mut runtime = Self {
            path,
            enabled,
            preamp_db,
            current: Equalizer::default(),
            stamp: None,
            checked_at: Instant::now(),
            reported_error: false,
        };
        runtime.reload();
        runtime
    }

    fn reload(&mut self) {
        if !self.enabled {
            return;
        }
        if !self.path.exists() {
            self.current = Equalizer::default();
            return;
        }
        match read(&self.path, self.preamp_db) {
            Ok(Some(equalizer)) => {
                println!("equalizer_loaded {}", equalizer.summary());
                self.current.update(equalizer);
                self.reported_error = false;
            }
            Ok(None) => {
                self.current = Equalizer::default();
            }
            Err(error) => {
                self.current = Equalizer::default();
                if !self.reported_error {
                    println!("equalizer_unavailable {error}");
                    self.reported_error = true;
                }
                // A half-written config may become valid on the next tick.
                self.stamp = None;
            }
        }
    }

    /// Called for every audio block; the config file is checked at most once a
    /// second, so a slider move in the app is picked up while music plays.
    pub fn process(&mut self, pcm: &mut [u8]) {
        if self.enabled && self.checked_at.elapsed() >= Duration::from_secs(1) {
            self.checked_at = Instant::now();
            let stamp = fs::metadata(&self.path)
                .and_then(|metadata| metadata.modified())
                .ok();
            if stamp != self.stamp {
                self.stamp = stamp;
                self.reload();
            }
        }
        self.current.process(pcm);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_file(tag: &str, json: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "equalizer-{tag}-{}.dat",
            uuid::Uuid::new_v4()
        ));
        let mut bytes = b"\x01\x02binary-prefix".to_vec();
        bytes.extend_from_slice(json.as_bytes());
        std::fs::write(&path, bytes).unwrap();
        path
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

    fn sine(freq: f64, frames: usize) -> Vec<u8> {
        let mut pcm = Vec::with_capacity(frames * 4);
        for index in 0..frames {
            let value =
                (0.25 * (2. * std::f64::consts::PI * freq * index as f64 / SAMPLE_RATE).sin()
                    * 32767.) as i16;
            pcm.extend_from_slice(&value.to_le_bytes());
            pcm.extend_from_slice(&value.to_le_bytes());
        }
        pcm
    }

    #[test]
    fn reads_binary_prefixed_config_and_follows_settings() {
        let path = config_file(
            "read",
            r#"{"account_config":{},"device_config":{"equalizer":{"active_preset_id":"custom","bands":[{"freq":60,"gain":10.5,"width":90},{"freq":230,"gain":7.6,"width":340},{"freq":910,"gain":-1.6,"width":1340},{"freq":3600,"gain":-7.9,"width":5200},{"freq":14000,"gain":-1.1,"width":13000}],"enabled":true,"modes":{}},"led":{}}}"#,
        );
        let equalizer = read(&path, None).unwrap().unwrap();
        assert_eq!(equalizer.filters.len(), 5);
        assert!((equalizer.preamp - 10f32.powf(-10.5 / 20.)).abs() < 1e-6);
        assert!(equalizer.summary().contains("preamp_db=-10.5"));
        let overridden = read(&path, Some(-3.0)).unwrap().unwrap();
        assert!((overridden.preamp - 10f32.powf(-3.0 / 20.)).abs() < 1e-6);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn disabled_or_empty_equalizer_is_passthrough() {
        for json in [
            r#"{"equalizer":{"enabled":false,"bands":[{"freq":60,"gain":10.0,"width":90}]}}"#,
            r#"{"equalizer":{"enabled":true,"bands":[]}}"#,
            r#"{"equalizer":{"enabled":true,"bands":[{"freq":60,"gain":0.0,"width":90}]}}"#,
        ] {
            let path = config_file("off", json);
            let mut equalizer = read(&path, None).unwrap().unwrap_or_default();
            let original = sine(1000., 512);
            let mut processed = original.clone();
            equalizer.process(&mut processed);
            assert_eq!(processed, original);
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn one_band_boosts_its_center_more_than_far_frequencies() {
        let band = [BandConfig {
            freq: 1000.,
            gain: 12.,
            width: 500.,
        }];
        let mut center = sine(1000., 48_000);
        let mut far = sine(10_000., 48_000);
        let mut center_eq = Equalizer::from_bands(&band, 1.);
        let mut far_eq = Equalizer::from_bands(&band, 1.);
        // Skip the filter's settling time, then measure the steady state.
        center_eq.process(&mut center[4096 * 4..]);
        far_eq.process(&mut far[4096 * 4..]);
        let center_rms = rms(&center[4096 * 4..]);
        let far_rms = rms(&far[4096 * 4..]);
        assert!(
            center_rms > far_rms * 2.,
            "center={center_rms} far={far_rms}"
        );
    }

    #[test]
    fn channels_have_independent_history() {
        let mut equalizer = Equalizer::from_bands(
            &[BandConfig {
                freq: 1000.,
                gain: 12.,
                width: 500.,
            }],
            1.,
        );
        let mut pcm = sine(1000., 4096);
        // Right channel is silence from the start and must stay silent.
        for frame in pcm.chunks_exact_mut(4) {
            frame[2..].copy_from_slice(&0i16.to_le_bytes());
        }
        equalizer.process(&mut pcm);
        assert!(rms(&pcm) > 0.);
        for frame in pcm.chunks_exact(4) {
            assert_eq!(i16::from_le_bytes([frame[2], frame[3]]), 0);
        }
    }
}
