//! Timed AirPlay playout.
//!
//! A phone sends audio *ahead* of the moment it must be heard, and how far ahead
//! depends on the application: a video app buffers more than a music app. A
//! fixed number of samples therefore cannot line sound up with picture — the
//! offset would follow whatever the sender happened to buffer, not the announced
//! latency. The sender does state the truth once a second: an AirPlay 1 sync
//! packet carries the RTP timestamp that should be audible at that instant
//! (`now_minus_latency`), and every block arrives with its own RTP timestamp.
//!
//! This module holds each block until its own moment, minus the delay the ALSA
//! sink itself adds (measured when the sink opens, see [`crate::audio`]). Nothing
//! here needs a tuned constant: the sender supplies the schedule, the sink
//! supplies its own latency, and the only number left is the jitter margin —
//! how far ahead of the speaker audio has to be queued to ride out a retransmit.
//!
//! Without a sync packet (senders that never send one, or the second between two
//! of them) there is nothing to line up against, so a block plays one jitter
//! margin after it arrives. That is the same schedule the anchors produce when
//! the sender paces its packets, which is what the protocol describes.
use crate::audio::{Output, FRAME_BYTES, SINK_RATE};
use shairplay::SyncAnchor;
use std::{
    collections::VecDeque,
    sync::mpsc::{channel, Receiver, Sender},
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// How far ahead of the speaker audio is queued to absorb network jitter.
///
/// This is a protocol buffer, not a tuning knob: the sender is told
/// `sink + MARGIN` as its `Audio-Latency`, so it paces itself to keep exactly
/// this much audio waiting here. Comfortably above LAN jitter and a retransmit.
pub const MARGIN: Duration = Duration::from_millis(150);

/// A block later than this is dropped instead of played out of step with the
/// picture; the next block continues on schedule.
const LATE_LIMIT: Duration = Duration::from_millis(120);

/// How far ahead of its moment a block is handed to the sink.
///
/// The sink pads idle time with 10 ms of silence; a block that arrives after
/// such a pad would play late and leave a hole in the stream. Handing it over
/// early is safe — the sink's write blocks while its buffers are full, so the
/// block still lands exactly at the end of the audio queued before it.
const LEAD: Duration = Duration::from_millis(40);

/// How far behind the sender's moment the sound is placed on purpose.
///
/// Two reasons, both about perception rather than about hiding an error:
///
/// * A lead is much easier to notice than the same amount of lag. The tolerated
///   range is asymmetric — ITU-R BT.1359 puts detection at about 45 ms ahead
///   against 125 ms behind — and EBU R37 asks for sound that never leads the
///   picture, allowing up to ~40 ms of lag.
/// * Our own numbers carry a few milliseconds of slack: the sink's buffering
///   oscillates around the measured value, and the sender's own send-ahead
///   jitters by tens of milliseconds from packet to packet.
///
/// So the audio is put a touch *after* the sender's moment instead of exactly on
/// it, which is the side of the tolerance that cannot be heard. It is reported in
/// the journal (`bias_ms`) so it stays visible, not hidden.
const LAG_BIAS: Duration = Duration::from_millis(30);
/// Stop queueing once this much audio waits here. A sender that bursts further
/// ahead than this is not pacing itself and there is nothing sensible to do with
/// the excess.
const MAX_QUEUE_FRAMES: u64 = 10 * SINK_RATE as u64;

/// How often the playout reports what it sees into the runtime log.
const REPORT_EVERY: Duration = Duration::from_secs(5);

/// Sync packets arrive every second; log one only this often.
const SYNC_LOG_EVERY: Duration = Duration::from_secs(30);

enum Message {
    Block {
        bytes: Vec<u8>,
        rtp: Option<u32>,
        /// Rate the sender's timestamps count in (the stream's own rate).
        stream_rate: u32,
        anchor: Option<SyncAnchor>,
    },
    Flush,
    Stop,
}

/// Handle used by the AirPlay session to hand blocks to the playout thread.
pub struct Playout {
    tx: Sender<Message>,
    worker: Option<JoinHandle<()>>,
}

impl Playout {
    /// Start the playout thread for one AirPlay stream.
    ///
    /// `sink` is the measured delay of the ALSA path; the RTP rate is taken per
    /// block, because the sender's timestamps count in the stream's rate (often
    /// 44.1 kHz) while the sink runs at 48 kHz.
    pub fn spawn(output: Output, sink: Duration) -> Self {
        let (tx, rx) = channel();
        let player = Player {
            output,
            sink,
            stream_rate: 44_100,
            anchor: None,
            queue: VecDeque::new(),
            frames: 0,
            late: 0,
            dropped: 0,
            lead_ms: 0,
            since_report: Instant::now(),
            // Print the first sync of a session right away.
            since_sync_log: Instant::now() - SYNC_LOG_EVERY,
        };
        let worker = std::thread::Builder::new()
            .name("airplay-playout".into())
            .spawn(move || player.run(rx))
            .ok();
        Self { tx, worker }
    }

    /// Queue one decoded block, in stream order.
    pub fn push(
        &self,
        bytes: Vec<u8>,
        rtp: Option<u32>,
        stream_rate: u32,
        anchor: Option<SyncAnchor>,
    ) {
        let _ = self.tx.send(Message::Block {
            bytes,
            rtp,
            stream_rate,
            anchor,
        });
    }

    /// Drop everything queued: the sender seeked or started a new track.
    pub fn flush(&self) {
        let _ = self.tx.send(Message::Flush);
    }
}

impl Drop for Playout {
    fn drop(&mut self) {
        // Ask the thread to finish and drop the handle. Joining is deliberately
        // avoided: the session is dropped from the AirPlay receive task, and a
        // wedged sink would then block the stream teardown. Once the sender is
        // gone the thread sees the disconnect by itself.
        let _ = self.tx.send(Message::Stop);
        self.worker.take();
    }
}

struct Queued {
    bytes: Vec<u8>,
    deadline: Instant,
    /// Sender timestamp and arrival instant, kept so the deadline can be
    /// recomputed when a sync packet finally anchors the timeline.
    rtp: Option<u32>,
    arrival: Instant,
}

struct Player {
    output: Output,
    sink: Duration,
    stream_rate: u32,
    anchor: Option<SyncAnchor>,
    queue: VecDeque<Queued>,
    /// Frames waiting in `queue`.
    frames: u64,
    late: u64,
    dropped: u64,
    /// How far ahead of its own moment the sender hands audio over.
    lead_ms: i64,
    since_report: Instant,
    since_sync_log: Instant,
}

impl Player {
    fn run(mut self, rx: Receiver<Message>) {
        loop {
            match rx.recv_timeout(Duration::from_millis(2)) {
                Ok(Message::Block {
                    bytes,
                    rtp,
                    stream_rate,
                    anchor,
                }) => self.enqueue(bytes, rtp, stream_rate, anchor),
                Ok(Message::Flush) => {
                    self.queue.clear();
                    self.frames = 0;
                }
                Ok(Message::Stop) => break,
                // A block becomes due on its own schedule, so a quiet channel is
                // normal and must not stop playout.
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if !self.play() {
                break;
            }
            self.report();
        }
    }

    fn enqueue(
        &mut self,
        bytes: Vec<u8>,
        rtp: Option<u32>,
        stream_rate: u32,
        anchor: Option<SyncAnchor>,
    ) {
        let arrival = Instant::now();
        if stream_rate > 0 {
            self.stream_rate = stream_rate;
        }
        if let Some(anchor) = anchor {
            if anchor_is_current(anchor, rtp, self.stream_rate) {
                let fresh = self.anchor.map(|old| old.at != anchor.at).unwrap_or(true);
                self.anchor = Some(anchor);
                if fresh {
                    if let Some(rtp) = rtp {
                        self.lead_ms = lead_ms(arrival, anchor, rtp, self.stream_rate);
                        // Once per session start and then rarely: a sync packet
                        // arrives every second and the log has to stay readable.
                        if self.since_sync_log.elapsed() >= SYNC_LOG_EVERY {
                            self.since_sync_log = Instant::now();
                            println!(
                                "airplay_sync playing_rtp={} lead_ms={}",
                                anchor.playing_rtp, self.lead_ms
                            );
                        }
                    }
                    // Blocks that arrived before the first sync were scheduled
                    // by arrival; now that the sender's timeline is known they
                    // have to move to their real moment.
                    self.reanchor();
                }
            } else if self.anchor.take().is_some() {
                // A leftover anchor from before a seek would place this block
                // minutes away from now; wait for the sender's next sync.
                println!("airplay_sync_stale");
            }
        }
        let frames = frames_in(&bytes);
        if self.frames + frames > MAX_QUEUE_FRAMES {
            self.dropped += 1;
            if self.dropped % 200 == 1 {
                println!("airplay_queue_full dropped={}", self.dropped);
            }
            return;
        }
        let deadline = handoff_at(
            arrival,
            rtp,
            self.anchor,
            self.stream_rate,
            self.sink_delay(),
        );
        self.frames += frames;
        self.queue.push_back(Queued {
            bytes,
            deadline,
            rtp,
            arrival,
        });
    }

    /// Recompute every queued deadline against the current anchor.
    ///
    /// Only later moments are adopted. A block that arrived before the first
    /// sync was scheduled by arrival; the sender's own timeline may put it a
    /// little later (it buffered ahead) and that is what we want. It can also
    /// put it earlier, but that time has already passed — pulling the deadline
    /// back would only make the block "late" and drop it, cutting audio at the
    /// start of a session for no gain.
    fn reanchor(&mut self) {
        let sink = self.sink_delay();
        let anchor = self.anchor;
        let rate = self.stream_rate;
        for entry in self.queue.iter_mut() {
            let deadline = handoff_at(entry.arrival, entry.rtp, anchor, rate, sink);
            if deadline > entry.deadline {
                entry.deadline = deadline;
            }
        }
    }

    /// The sink's own delay: read live, because a reopened sink measures itself
    /// again and the schedule has to follow the number the sender was told.
    fn sink(&self) -> Duration {
        self.output.sink_latency().unwrap_or(self.sink)
    }

    /// Head start to give the sink so the sound lands *after* the sender's
    /// moment: the measured sink delay minus [`LAG_BIAS`].
    fn sink_delay(&self) -> Duration {
        head_start(self.sink())
    }

    /// Hand over every block that is about to be needed. Returns `false` when
    /// the sink is gone and there is nothing left to feed.
    fn play(&mut self) -> bool {
        loop {
            let now = Instant::now();
            let Some(front) = self.queue.front() else {
                return true;
            };
            if front.deadline > now + LEAD {
                return true;
            }
            let Some(entry) = self.queue.pop_front() else {
                return true;
            };
            self.frames = self.frames.saturating_sub(frames_in(&entry.bytes));
            if is_late(now, entry.deadline, duration_of(&entry.bytes)) {
                self.late += 1;
                if self.late % 25 == 1 {
                    println!("airplay_late_drop late={}", self.late);
                }
                continue;
            }
            if self.output.write_air(&entry.bytes).is_err() {
                println!("airplay_write_error");
                return false;
            }
        }
    }

    fn report(&mut self) {
        if self.since_report.elapsed() < REPORT_EVERY {
            return;
        }
        self.since_report = Instant::now();
        // A sender hands audio over only a little ahead of the moment it must be
        // heard. If our own chain is slower than that lead, the sound cannot
        // reach the speaker in time and is late by the difference, no matter how
        // the blocks are scheduled — report it instead of hiding it.
        let behind = (self.sink().as_millis() as i64 - self.lead_ms).max(0);
        println!(
            "airplay_playout lead_ms={} queued_ms={} sink_ms={} bias_ms={} behind_ms={} late={} dropped={}",
            self.lead_ms,
            self.frames * 1000 / u64::from(SINK_RATE),
            self.sink().as_millis(),
            LAG_BIAS.as_millis(),
            behind,
            self.late,
            self.dropped,
        );
    }
}

/// Head start to give the sink for a block that must be audible at its moment.
///
/// Handing audio over later makes it audible later, so the deliberate lag is
/// taken *off* the head start: the block is handed over `LAG_BIAS` later than the
/// sink alone would need, and therefore becomes audible `LAG_BIAS` after the
/// sender's moment instead of exactly on it.
pub fn head_start(sink: Duration) -> Duration {
    sink.saturating_sub(LAG_BIAS)
}

/// When the first byte of a block must be handed to the sink.
///
/// With a sync anchor the sender's own moment for the block is known, and the
/// sink needs its measured latency of head start. Without one, the block plays
/// one jitter margin after it arrived. Either way the answer can never be
/// earlier than the moment the block exists: a sender that is already behind
/// (its first sync says "this is audible now" while the audio is still in
/// flight) simply plays as soon as it can instead of being marked late.
pub fn handoff_at(
    arrival: Instant,
    rtp: Option<u32>,
    anchor: Option<SyncAnchor>,
    stream_rate: u32,
    sink: Duration,
) -> Instant {
    let deadline = match (rtp, anchor) {
        (Some(timestamp), Some(anchor)) if stream_rate > 0 => {
            let audible = audible_at(anchor, timestamp, stream_rate);
            audible.checked_sub(sink).unwrap_or(audible)
        }
        _ => arrival.checked_add(MARGIN).unwrap_or(arrival),
    };
    deadline.max(arrival)
}

/// The instant the sender expects a timestamp to be audible, knowing that
/// `playing_rtp` is audible at `anchor.at`.
fn audible_at(anchor: SyncAnchor, timestamp: u32, stream_rate: u32) -> Instant {
    let frames = i64::from(timestamp.wrapping_sub(anchor.playing_rtp) as i32);
    let offset = Duration::from_secs_f64(frames.unsigned_abs() as f64 / f64::from(stream_rate));
    let shifted = if frames >= 0 {
        anchor.at.checked_add(offset)
    } else {
        anchor.at.checked_sub(offset)
    };
    shifted.unwrap_or(anchor.at)
}

/// How far ahead of its own moment the sender handed this block over.
fn lead_ms(arrival: Instant, anchor: SyncAnchor, timestamp: u32, stream_rate: u32) -> i64 {
    let audible = audible_at(anchor, timestamp, stream_rate);
    let lead = audible.saturating_duration_since(arrival);
    lead.as_millis() as i64
}

/// Reject anchors that cannot describe this block: a leftover from before a
/// seek would put it minutes away. A sender may buffer a few seconds ahead and
/// a block may be slightly overdue when a retransmit lands, hence the wide but
/// finite window.
fn anchor_is_current(anchor: SyncAnchor, rtp: Option<u32>, stream_rate: u32) -> bool {
    let (Some(timestamp), true) = (rtp, stream_rate > 0) else {
        return false;
    };
    let ahead =
        f64::from(timestamp.wrapping_sub(anchor.playing_rtp) as i32) / f64::from(stream_rate);
    (-2.0..=12.0).contains(&ahead)
}

fn is_late(now: Instant, deadline: Instant, duration: Duration) -> bool {
    now > deadline + duration + LATE_LIMIT
}

fn frames_in(bytes: &[u8]) -> u64 {
    (bytes.len() / FRAME_BYTES) as u64
}

fn duration_of(bytes: &[u8]) -> Duration {
    Duration::from_secs_f64(frames_in(bytes) as f64 / f64::from(SINK_RATE))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(at: Instant, playing_rtp: u32) -> SyncAnchor {
        SyncAnchor { playing_rtp, at }
    }

    #[test]
    fn a_block_without_a_sync_packet_waits_one_margin() {
        let arrival = Instant::now();
        let deadline = handoff_at(
            arrival,
            Some(44_100),
            None,
            44_100,
            Duration::from_millis(200),
        );
        assert_eq!(deadline, arrival + MARGIN);
        // A sender that provides no timing at all is treated the same way.
        let deadline = handoff_at(arrival, None, None, 44_100, Duration::from_millis(200));
        assert_eq!(deadline, arrival + MARGIN);
    }

    #[test]
    fn the_sender_timeline_decides_and_the_sink_latency_is_subtracted() {
        let at = Instant::now();
        let anchor = anchor(at, 100_000);
        // This block keeps 4410 (100 ms at 44.1 kHz) frames after the anchor, and
        // the sink itself holds the sound for 40 ms.
        let deadline = handoff_at(
            at,
            Some(104_410),
            Some(anchor),
            44_100,
            Duration::from_millis(40),
        );
        assert_eq!(deadline, at + Duration::from_millis(60));
        // One second later in the stream, one second later on the clock.
        let deadline = handoff_at(
            at,
            Some(144_100),
            Some(anchor),
            44_100,
            Duration::from_millis(40),
        );
        assert_eq!(deadline, at + Duration::from_millis(960));
    }

    #[test]
    fn a_block_is_never_handed_over_before_it_arrived() {
        let at = Instant::now();
        // The sender is already behind: its anchor says this block was due
        // 100 ms ago, and the sink would need another 120 ms of head start.
        let anchor = anchor(at, 44_100);
        let deadline = handoff_at(
            at,
            Some(44_100 - 4_410),
            Some(anchor),
            44_100,
            Duration::from_millis(120),
        );
        assert_eq!(deadline, at, "plays as soon as it is here");
        // The same holds for the arrival fallback when the sink is slower than
        // the jitter margin.
        let deadline = handoff_at(at, None, None, 44_100, Duration::from_millis(400));
        assert_eq!(deadline, at + MARGIN);
    }

    #[test]
    fn timestamps_that_wrapped_still_land_in_the_right_place() {
        let at = Instant::now();
        // The sender's clock wrapped between the anchor and this block.
        let anchor = anchor(at, u32::MAX - 220);
        let deadline = handoff_at(at, Some(220), Some(anchor), 44_100, Duration::ZERO);
        assert_eq!(deadline, at + Duration::from_millis(10));
    }

    #[test]
    fn a_block_far_off_the_anchor_is_not_scheduled_by_it() {
        let at = Instant::now();
        let anchor = anchor(at, 10_000);
        // Stream position 10 s ahead: a sender may legitimately burst that far.
        assert!(anchor_is_current(anchor, Some(10_000 + 441_000), 44_100));
        // A minute behind: the anchor survived a seek and is useless.
        assert!(!anchor_is_current(
            anchor,
            Some(10_000u32.wrapping_sub(2_646_000)),
            44_100
        ));
        // Without a timestamp there is nothing to compare.
        assert!(!anchor_is_current(anchor, None, 44_100));
    }

    #[test]
    fn only_blocks_well_past_their_moment_are_dropped() {
        let deadline = Instant::now();
        let block = Duration::from_millis(8);
        assert!(!is_late(deadline + block, deadline, block));
        assert!(!is_late(deadline + block + LATE_LIMIT / 2, deadline, block));
        assert!(is_late(deadline + block + LATE_LIMIT * 2, deadline, block));
    }

    #[test]
    fn the_deliberate_lag_puts_the_sound_behind_the_sender() {
        let at = Instant::now();
        let sink = Duration::from_millis(86);
        // A block 100 ms after the anchor must become audible 100 ms + the lag
        // after the anchor — behind the picture, never ahead of it.
        let deadline = handoff_at(
            at,
            Some(4_410),
            Some(anchor(at, 0)),
            44_100,
            head_start(sink),
        );
        assert_eq!(deadline + sink, at + Duration::from_millis(130));
        // Sanity: the head start really is shorter than the sink's delay.
        assert_eq!(head_start(sink), sink - LAG_BIAS);
    }

    #[test]
    fn the_deliberate_lag_stays_inside_the_tolerated_range() {
        // EBU R37: sound may sit up to ~40 ms behind the picture but must not
        // lead it. Anything outside that range would be a real sync error in one
        // direction or the other, not a perceptual guard.
        assert!(LAG_BIAS >= Duration::from_millis(10), "too small to matter");
        assert!(LAG_BIAS <= Duration::from_millis(40), "past the standard");
    }

    #[test]
    fn sender_lead_is_measured_from_the_anchor() {
        let at = Instant::now();
        // `playing_rtp` is audible now, so a block 2205 frames further ahead
        // (50 ms at 44.1 kHz) was handed over 50 ms before its moment.
        assert_eq!(lead_ms(at, anchor(at, 0), 2_205, 44_100), 50);
    }
}
