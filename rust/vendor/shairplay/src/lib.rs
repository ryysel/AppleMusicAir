#![doc = "Pure Rust AirPlay server library.

`shairplay` is a complete reimplementation of the [shairplay](https://github.com/juhovh/shairplay)
C library in safe Rust. It provides an AirPlay (RAOP) server that can receive audio streams
from Apple devices on the local network.

# Quick Start

```rust,no_run
use std::sync::Arc;
use shairplay::{RaopServer, AudioHandler, AudioSession, AudioFormat};

struct MyHandler;
impl AudioHandler for MyHandler {
    fn audio_init(&self, format: AudioFormat) -> Box<dyn AudioSession> {
        Box::new(MySession)
    }
}

struct MySession;
impl AudioSession for MySession {
    fn audio_process(&mut self, samples: &[f32]) {
        // F32 interleaved PCM — same format for AP1 and AP2
    }
}

# async fn run() -> Result<(), shairplay::ShairplayError> {
let handler = Arc::new(MyHandler);
let mut server = RaopServer::builder()
    .name(\"My Speaker\")
    .hwaddr([0x48, 0x5d, 0x60, 0x7c, 0xee, 0x22])
    .port(5000)
    .build(handler)?;

server.start().await?;
// Server is now discoverable via AirPlay on the local network
# Ok(())
# }
```

# Architecture

- [`raop`] — RAOP/AirPlay server, RTSP handlers, RTP streaming, audio buffering
- [`crypto`] — RSA, Ed25519/Curve25519 pairing, AES-CTR, FairPlay DRM (feature `fairplay`, on by default, see docs/fairplay-provenance.md), ChaCha20-Poly1305
- `codec` — Audio decoders (ALAC, AAC) and resampling (internal)
- [`proto`] — SDP, HTTP/RTSP, binary plist, HTTP Digest auth
- [`net`] — Async TCP server (tokio), mDNS service registration, PTP timing
- [`error`] — Error types

# Feature Flags

- `pipewire-auth-setup-compat` - experimental classic-RAOP probe acknowledgement; requires explicit runtime opt-in, not MFi authentication
- `diagnostic-headers` — opt-in, redacted RTSP header diagnostics
- `dangerous-raw-headers` — adds raw header diagnostics for debug-assertion builds
- `ap2` — AirPlay 2 support (SRP-6a pairing, buffered AAC, encrypted transport)
- `video` — Experimental screen mirroring (implies `ap2`)
"]

pub(crate) mod codec;
#[doc(hidden)]
pub mod crypto;
#[doc(hidden)]
pub mod dacp;
pub mod error;
#[doc(hidden)]
pub mod net;
#[doc(hidden)]
pub mod proto;
#[doc(hidden)]
pub mod raop;
pub(crate) mod util;

pub use error::ShairplayError;
pub use net::mdns::AirPlayServiceInfo;
pub use net::mdns_scope::{MdnsScope, MdnsScopeApplied};
#[cfg(feature = "diagnostic-headers")]
pub use net::protocol_diagnostics::HeaderDiagnostics;
pub use net::server::BindConfig;
#[cfg(feature = "hls")]
pub use raop::hls::{HlsHandler, HlsSession};
#[cfg(feature = "video")]
pub use raop::video::{PacketKind, VideoHandler, VideoPacket, VideoSession};
#[cfg(feature = "ap2")]
pub use raop::{AirPlayMode, MemoryPairingStore, PairingStore};
pub use raop::{
    Ap1Codec, Ap1Encryption, AudioCodec, AudioFormat, AudioHandler, AudioSession, AudioTiming,
    RaopServer, RaopServerBuilder, RemoteCommand, RemoteControl, SyncAnchor, TrackMetadata,
};

use std::sync::atomic::{AtomicU32, Ordering};

/// `Audio-Latency` this receiver reports to senders, in 44100-sample units.
///
/// Zero means "not measured yet": senders then get [`DEFAULT_AUDIO_LATENCY`].
static AUDIO_LATENCY: AtomicU32 = AtomicU32::new(0);

/// Fallback `Audio-Latency` when the application has not measured its output.
///
/// 8820 samples is 200 ms at 44.1 kHz — the buffer a receiver of this class
/// traditionally reports, and the value this crate shipped with before the
/// latency became measurable.
pub const DEFAULT_AUDIO_LATENCY: u32 = 8820;

/// Report the receiver's real output latency, in 44100-sample units.
///
/// Senders delay the picture by this amount (AirPlay 1 `Audio-Latency`) and
/// send audio this far ahead of playout, so it has to describe the whole path
/// from the sender's hand-over to the speaker, not a protocol constant. Call it
/// whenever the output path is opened or re-measured; a new value applies to
/// the next `RECORD`.
pub fn set_audio_latency(samples: u32) {
    AUDIO_LATENCY.store(samples, Ordering::Relaxed);
}

/// The `Audio-Latency` in effect: what the application measured, else the
/// `AIRPLAY_LATENCY` environment variable, else [`DEFAULT_AUDIO_LATENCY`].
pub fn audio_latency_samples() -> u32 {
    let measured = AUDIO_LATENCY.load(Ordering::Relaxed);
    if measured > 0 {
        return measured;
    }
    std::env::var("AIRPLAY_LATENCY")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|samples| *samples > 0)
        .unwrap_or(DEFAULT_AUDIO_LATENCY)
}
