use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant, SystemTime};

const PACKET_FRAMES: usize = 1024;
const MAX_DESCRIPTOR_BYTES: usize = 256 * 1024;
const MAX_BUFFER_BYTES: usize = 8 * 1024 * 1024;

/// Fixed counters only: callbacks never allocate or acquire a lock for metrics.
pub struct Metrics {
    origin: Instant,
    queued_ns: AtomicU64,
    high_water_ns: AtomicU64,
    callback_ns: AtomicU64,
    consumed_ns: AtomicU64,
    durable_ns: AtomicU64,
    callback_frames: AtomicU64,
    first_loss: AtomicU64,
    accepted: AtomicU64,
    accepted_ns: AtomicU64,
    pcm_bytes: usize,
    descriptor_bytes: usize,
    capacity_ms: usize,
    dropped_frames: AtomicU64,
    seal_ms: [AtomicU64; 8],
    callback_us: [AtomicU64; 8],
    callback_max_ns: AtomicU64,
    callback_deadline_misses: AtomicU64,
    input_rate: AtomicU64,
    native_error_kind: AtomicU64,
    native_notices: AtomicU64,
    exclusion_generation: AtomicU64,
}
#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub struct MetricsView {
    pub callback_frames: u64,
    #[serde(default)]
    pub first_lost_frame: Option<u64>,
    #[serde(default)]
    pub accepted_frames: u64,
    #[serde(default)]
    pub accepted_age_ms: Option<u64>,
    #[serde(default)]
    pub pcm_bytes: usize,
    #[serde(default)]
    pub descriptor_bytes: usize,
    #[serde(default)]
    pub capacity_ms: usize,
    pub dropped_frames: u64,
    pub queued_ms: u64,
    pub ring_high_water_ms: u64,
    pub callback_age_ms: Option<u64>,
    pub consumed_age_ms: Option<u64>,
    pub durable_age_ms: Option<u64>,
    /// <=1/5/10/50/100/500/1000 ms, then overflow; lifetime counts.
    pub seal_histogram: [u64; 8],
    pub callback_histogram_us: [u64; 8],
    pub callback_max_ns: u64,
    pub callback_deadline_misses: u64,
    pub input_rate: u64,
    #[serde(default)]
    pub native_error_kind: u64,
    #[serde(default)]
    pub native_notices: u64,
    #[serde(default)]
    pub exclusion_generation: u64,
}
impl Metrics {
    fn new(pcm_bytes: usize, descriptor_bytes: usize, capacity_ms: usize) -> Self {
        Self {
            origin: Instant::now(),
            queued_ns: AtomicU64::new(0),
            high_water_ns: AtomicU64::new(0),
            callback_ns: AtomicU64::new(0),
            consumed_ns: AtomicU64::new(0),
            durable_ns: AtomicU64::new(0),
            callback_frames: AtomicU64::new(0),
            first_loss: AtomicU64::new(u64::MAX),
            accepted: AtomicU64::new(0),
            accepted_ns: AtomicU64::new(0),
            pcm_bytes,
            descriptor_bytes,
            capacity_ms,
            dropped_frames: AtomicU64::new(0),
            seal_ms: std::array::from_fn(|_| AtomicU64::new(0)),
            callback_us: std::array::from_fn(|_| AtomicU64::new(0)),
            callback_max_ns: AtomicU64::new(0),
            callback_deadline_misses: AtomicU64::new(0),
            input_rate: AtomicU64::new(0),
            native_error_kind: AtomicU64::new(0),
            native_notices: AtomicU64::new(0),
            exclusion_generation: AtomicU64::new(0),
        }
    }
    fn now(&self) -> u64 {
        self.origin.elapsed().as_nanos() as u64 + 1
    }
    pub fn accepted(&self, frames: usize) {
        if frames != 0 {
            self.accepted.fetch_add(frames as u64, Ordering::Relaxed);
            self.accepted_ns.store(self.now(), Ordering::Relaxed);
        }
    }
    pub fn sealed(&self, elapsed: Duration) {
        self.durable_ns.store(self.now(), Ordering::Relaxed);
        let bucket = [1, 5, 10, 50, 100, 500, 1000]
            .iter()
            .position(|v| elapsed.as_millis() <= *v)
            .unwrap_or(7);
        self.seal_ms[bucket].fetch_add(1, Ordering::Relaxed);
    }
    pub fn native_error(&self, kind: u64, fatal: bool) {
        if fatal {
            self.native_error_kind.store(kind, Ordering::Relaxed);
        }
        if !fatal {
            self.native_notices.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn native_error_kind(&self) -> u64 {
        self.native_error_kind.load(Ordering::Relaxed)
    }
    pub fn exclusion_generation(&self, generation: u64) {
        self.exclusion_generation
            .store(generation, Ordering::Release);
    }
    pub fn view(&self) -> MetricsView {
        let now = self.now();
        let age = |v: &AtomicU64| {
            let value = v.load(Ordering::Relaxed);
            (value != 0).then(|| now.saturating_sub(value) / 1_000_000)
        };
        MetricsView {
            callback_frames: self.callback_frames.load(Ordering::Relaxed),
            first_lost_frame: match self.first_loss.load(Ordering::Acquire) {
                u64::MAX => None,
                n => Some(n),
            },
            accepted_frames: self.accepted.load(Ordering::Relaxed),
            accepted_age_ms: age(&self.accepted_ns),
            pcm_bytes: self.pcm_bytes,
            descriptor_bytes: self.descriptor_bytes,
            capacity_ms: self.capacity_ms,
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
            queued_ms: self.queued_ns.load(Ordering::Relaxed) / 1_000_000,
            ring_high_water_ms: self.high_water_ns.load(Ordering::Relaxed) / 1_000_000,
            callback_age_ms: age(&self.callback_ns),
            consumed_age_ms: age(&self.consumed_ns),
            durable_age_ms: age(&self.durable_ns),
            seal_histogram: std::array::from_fn(|i| self.seal_ms[i].load(Ordering::Relaxed)),
            callback_histogram_us: std::array::from_fn(|i| {
                self.callback_us[i].load(Ordering::Relaxed)
            }),
            callback_max_ns: self.callback_max_ns.load(Ordering::Relaxed),
            callback_deadline_misses: self.callback_deadline_misses.load(Ordering::Relaxed),
            input_rate: self.input_rate.load(Ordering::Relaxed),
            native_error_kind: self.native_error_kind(),
            native_notices: self.native_notices.load(Ordering::Relaxed),
            exclusion_generation: self.exclusion_generation.load(Ordering::Acquire),
        }
    }
}

/// Arrival time checks wall-clock discontinuity; start_at maps actual samples.
pub struct AudioPacket {
    pub at: Instant,
    pub wall_at: SystemTime,
    pub start_at: Option<Instant>,
    pub sample_start_ns: Option<i64>,
    pub callback_end_ns: Option<i64>,
    pub samples: Vec<f32>,
    pub rate: u32,
    pub channels: usize,
}

/// Only this descriptor publishes a callback. Its samples are already in the
/// PCM ring when it becomes visible. There is one producer and one consumer.
struct Callback {
    at: Instant,
    wall_at: SystemTime,
    start_at: Option<Instant>,
    captured_ns: Option<i64>,
    frames: usize,
    rate: u32,
    channels: usize,
}

pub struct AudioSender {
    ready: Producer<Callback>,
    pcm: Producer<f32>,
    max_channels: usize,
    metrics: Arc<Metrics>,
}

pub struct AudioReceiver {
    ready: Consumer<Callback>,
    pcm: Consumer<f32>,
    current: Option<(Callback, usize)>,
    samples: Vec<f32>,
    metrics: Arc<Metrics>,
}

pub fn channel(rate: u32, channels: usize) -> Result<(AudioSender, AudioReceiver), String> {
    if rate == 0 || channels == 0 || channels > 256 {
        return Err("invalid audio source format".into());
    }
    let frames = (rate as usize)
        .saturating_mul(2)
        .min(MAX_BUFFER_BYTES / (channels * size_of::<f32>()) - PACKET_FRAMES);
    let descriptors = frames
        .div_ceil(64)
        .clamp(2, MAX_DESCRIPTOR_BYTES / size_of::<Callback>() - 1);
    let (ready, ready_rx) = RingBuffer::new(descriptors);
    let (pcm, pcm_rx) = RingBuffer::new(frames * channels);
    let metrics = Arc::new(Metrics::new(
        (frames + PACKET_FRAMES) * channels * size_of::<f32>(),
        (descriptors + 1) * size_of::<Callback>(),
        frames * 1000 / rate as usize,
    ));
    Ok((
        AudioSender {
            ready,
            pcm,
            max_channels: channels,
            metrics: Arc::clone(&metrics),
        },
        AudioReceiver {
            ready: ready_rx,
            pcm: pcm_rx,
            current: None,
            samples: Vec::with_capacity(PACKET_FRAMES * channels),
            metrics,
        },
    ))
}

impl AudioSender {
    pub fn metrics(&self) -> Arc<Metrics> {
        Arc::clone(&self.metrics)
    }
    /// No allocation, locks, waiting, logging, or filesystem work in callbacks.
    /// A full queue rejects this callback atomically, never overwrites audio.
    pub fn enqueue<T: Copy>(
        &mut self,
        data: &[T],
        rate: u32,
        channels: usize,
        captured_ns: Option<i64>,
        convert: impl Fn(T) -> f32,
    ) -> bool {
        let began = Instant::now();
        self.metrics
            .input_rate
            .store(rate as u64, Ordering::Relaxed);
        self.metrics
            .callback_ns
            .store(self.metrics.now(), Ordering::Relaxed);
        let frames = if channels == 0 {
            0
        } else {
            (data.len() / channels) as u64
        };
        let offset = self
            .metrics
            .callback_frames
            .fetch_add(frames, Ordering::Relaxed);
        // A rejected callback closes this stream. Even if the consumer catches
        // up, new samples must not be joined to the prefix before the loss.
        let success = self.metrics.first_loss.load(Ordering::Relaxed) == u64::MAX
            && self.enqueue_inner(data, rate, channels, captured_ns, convert);
        if !success {
            self.metrics.first_loss.fetch_min(offset, Ordering::Release);
            self.metrics
                .dropped_frames
                .fetch_add(frames, Ordering::Relaxed);
        }
        let elapsed = began.elapsed();
        let ns = elapsed.as_nanos() as u64;
        self.metrics
            .callback_max_ns
            .fetch_max(ns, Ordering::Relaxed);
        let bucket = [10, 50, 100, 250, 500, 1000, 5000]
            .iter()
            .position(|v| elapsed.as_micros() <= *v)
            .unwrap_or(7);
        self.metrics.callback_us[bucket].fetch_add(1, Ordering::Relaxed);
        if rate > 0 && frames > 0 && ns > frames.saturating_mul(1_000_000_000) / rate as u64 {
            self.metrics
                .callback_deadline_misses
                .fetch_add(1, Ordering::Relaxed);
        }
        success
    }
    fn enqueue_inner<T: Copy>(
        &mut self,
        data: &[T],
        rate: u32,
        channels: usize,
        captured_ns: Option<i64>,
        convert: impl Fn(T) -> f32,
    ) -> bool {
        if rate == 0
            || channels == 0
            || data.is_empty()
            || data.len() % channels != 0
            || channels > self.max_channels
            || self.ready.is_abandoned()
            || self.ready.slots() == 0
            || data.len() > self.pcm.slots()
        {
            return false;
        }
        let frames = data.len() / channels;
        let duration_ns = frames as u64 * 1_000_000_000 / rate as u64;
        if self
            .metrics
            .queued_ns
            .load(Ordering::Acquire)
            .saturating_add(duration_ns)
            > 2_000_000_000
        {
            return false;
        }
        let at = Instant::now();
        let callback = Callback {
            at,
            wall_at: SystemTime::now(),
            start_at: at.checked_sub(Duration::from_secs_f64(frames as f64 / rate as f64)),
            captured_ns,
            frames,
            rate,
            channels,
        };
        let Ok(chunk) = self.pcm.write_chunk_uninit(data.len()) else {
            return false;
        };
        chunk.fill_from_iter(data.iter().copied().map(convert));
        let queued = self
            .metrics
            .queued_ns
            .fetch_add(duration_ns, Ordering::Release)
            + duration_ns;
        self.metrics
            .high_water_ns
            .fetch_max(queued, Ordering::Relaxed);
        // slots() above reserved a descriptor for the sole producer.
        self.ready.push(callback).is_ok()
    }
}

impl AudioReceiver {
    pub fn metrics(&self) -> Arc<Metrics> {
        Arc::clone(&self.metrics)
    }
    pub fn overflowed(&self) -> bool {
        self.metrics.first_loss.load(Ordering::Acquire) != u64::MAX
    }
    fn next_packet(&mut self) -> Result<AudioPacket, RecvTimeoutError> {
        let (callback, offset) = self.current.take().ok_or(RecvTimeoutError::Disconnected)?;
        let Callback {
            at,
            wall_at,
            start_at,
            captured_ns,
            frames,
            rate,
            channels,
        } = callback;
        let take = PACKET_FRAMES.min(frames - offset);
        let ns = |n: usize| n as u64 * 1_000_000_000 / rate as u64;
        let mut samples = std::mem::take(&mut self.samples);
        samples.resize(take * channels, 0.);
        self.pcm
            .pop_entire_slice(&mut samples)
            .map_err(|_| RecvTimeoutError::Disconnected)?;
        // Difference of boundaries preserves fractional frame durations
        // exactly even when a callback spans several returned packets.
        self.metrics
            .queued_ns
            .fetch_sub(ns(offset + take) - ns(offset), Ordering::AcqRel);
        self.metrics
            .consumed_ns
            .store(self.metrics.now(), Ordering::Relaxed);
        if offset + take < frames {
            self.current = Some((callback, offset + take));
        }
        Ok(AudioPacket {
            at,
            wall_at,
            samples,
            rate,
            channels,
            start_at: start_at
                .and_then(|t| t.checked_add(Duration::from_secs_f64(offset as f64 / rate as f64))),
            sample_start_ns: captured_ns.and_then(|t| t.checked_add(ns(offset) as i64)),
            callback_end_ns: captured_ns.and_then(|t| t.checked_add(ns(frames) as i64)),
        })
    }
    /// Only the normalizer may wait. Short sleeps avoid callback-side wakeups.
    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<AudioPacket, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        loop {
            // Acquire the terminal flag before checking the queue. All
            // descriptors preceding that discontinuity must be drained first.
            let ended = self.overflowed() || self.ready.is_abandoned();
            if self.current.is_none() {
                self.current = self.ready.pop().ok().map(|c| (c, 0));
            }
            if self.current.is_some() {
                return self.next_packet();
            }
            if ended {
                return Err(RecvTimeoutError::Disconnected);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(RecvTimeoutError::Timeout);
            }
            std::thread::sleep(left.min(Duration::from_millis(1)));
        }
    }
    pub fn recycle(&mut self, packet: AudioPacket) {
        self.samples = packet.samples;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_are_reused_and_overflow_never_overwrites() {
        let (mut tx, mut rx) = channel(48000, 2).unwrap();
        let samples = vec![0.25; 2048];
        let mut pointers = std::collections::HashSet::new();
        let count = 48000 * 2 / PACKET_FRAMES;
        for _ in 0..count {
            assert!(tx.enqueue(&samples, 48000, 2, None, |x| x));
        }

        for _ in 0..count {
            let packet = rx.recv_timeout(Duration::ZERO).unwrap();
            pointers.insert(packet.samples.as_ptr() as usize);
            assert_eq!(packet.samples, samples);
            rx.recycle(packet);
        }
        for _ in 0..count * 10 {
            assert!(tx.enqueue(&samples, 48000, 2, None, |x| x));
            let packet = rx.recv_timeout(Duration::ZERO).unwrap();
            assert!(pointers.contains(&(packet.samples.as_ptr() as usize)));
            rx.recycle(packet);
        }
        assert_eq!(pointers.len(), 1);
        let view = rx.metrics().view();
        assert_eq!(view.dropped_frames, 0);
        assert_eq!(view.callback_frames, (count * 11) as u64 * 1024);
        assert_eq!(view.queued_ms, 0);
        assert!(view.ring_high_water_ms <= 2000);
        assert_eq!(
            view.callback_histogram_us.iter().sum::<u64>(),
            (count * 11) as u64
        );
    }

    #[test]
    fn split_callbacks_preserve_samples_and_monotonic_sample_time() {
        let (mut tx, mut rx) = channel(44100, 2).unwrap();
        let input: Vec<i16> = (0..10000).map(|n| n as i16).collect();
        let mut start = None;
        assert!(tx.enqueue(&input, 44100, 2, None, |v| v as f32));
        let mut recovered = Vec::new();
        while let Ok(packet) = rx.recv_timeout(Duration::ZERO) {
            let start = *start.get_or_insert(packet.start_at.unwrap());
            let expected = start + Duration::from_secs_f64((recovered.len() / 2) as f64 / 44100.);
            assert_eq!(packet.start_at, Some(expected));
            recovered.extend_from_slice(&packet.samples);
            rx.recycle(packet);
        }
        assert_eq!(
            recovered,
            input.iter().map(|v| *v as f32).collect::<Vec<_>>()
        );
        assert!(!tx.enqueue(&[1.0; 3], 44100, 2, None, |v| v));
        drop(tx);
        assert!(matches!(
            rx.recv_timeout(Duration::ZERO),
            Err(RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn unusual_formats_still_have_a_byte_budget() {
        for (rate, channels) in [(48000, 1), (192000, 8), (384000, 256)] {
            let (tx, _) = channel(rate, channels).unwrap();
            let view = tx.metrics.view();
            assert!(view.pcm_bytes <= MAX_BUFFER_BYTES);
            assert!(view.descriptor_bytes <= MAX_DESCRIPTOR_BYTES);
            assert!(view.capacity_ms <= 2000);
        }
    }
    #[test]
    fn mono_callbacks_respect_time_budget_in_a_stereo_pool() {
        let (mut tx, mut rx) = channel(48000, 2).unwrap();
        let samples = vec![0.1; 48000];
        assert!(tx.enqueue(&samples, 48000, 1, Some(1_000_000_000), |v| v));
        assert!(tx.enqueue(&samples, 48000, 1, Some(2_000_000_000), |v| v));
        assert!(!tx.enqueue(&[0.1; 1024], 48000, 1, None, |v| v));
        let first = rx.recv_timeout(Duration::ZERO).unwrap();
        assert_eq!(first.callback_end_ns, Some(2_000_000_000));
        rx.recycle(first);
        assert!(!tx.enqueue(&[0.1; 1024], 48000, 1, None, |v| v));
        assert_eq!(tx.metrics.view().first_lost_frame, Some(96_000));
    }

    #[test]
    fn paused_consumer_preserves_whole_callbacks_and_first_discontinuity() {
        const RATES: [usize; 5] = [64, 128, 256, 480, 1024];
        for channels in [1, 2] {
            for pattern in 0..=RATES.len() {
                for pause_ms in [100usize, 250, 500, 1_000, 2_001] {
                    let (mut tx, mut rx) = channel(48_000, channels).unwrap();
                    let mut frames = 0;
                    let mut i = 0;
                    while frames < pause_ms * 48 {
                        let n = RATES
                            .get(pattern)
                            .copied()
                            .unwrap_or(RATES[i % RATES.len()]);
                        let data: Vec<u32> = (frames * channels..(frames + n) * channels)
                            .map(|x| x as u32)
                            .collect();
                        let ok = tx.enqueue(
                            &data,
                            48_000,
                            channels,
                            Some(frames as i64 * 1_000_000 / 48),
                            |x| x as f32,
                        );
                        if !ok {
                            assert!(frames + n > 96_000);
                            break;
                        }
                        frames += n;
                        i += 1;
                    }
                    if pause_ms > 2000 {
                        assert_eq!(tx.metrics.view().first_lost_frame, Some(frames as u64));
                        assert!(frames >= 93 * 1024);
                    } else {
                        assert!(frames >= pause_ms * 48);
                        assert!(!rx.overflowed());
                    }
                    let mut read = 0;
                    while let Ok(packet) = rx.recv_timeout(Duration::ZERO) {
                        assert_eq!(
                            packet.sample_start_ns,
                            Some((read / channels) as i64 * 1_000_000 / 48)
                        );
                        for &sample in &packet.samples {
                            assert_eq!(sample, read as f32);
                            read += 1;
                        }
                        rx.recycle(packet);
                    }
                    assert_eq!(read, frames * channels);
                    assert_eq!(tx.metrics.view().queued_ms, 0);
                    if pause_ms > 2000 {
                        assert!(!tx.enqueue(&[0.; 64], 48_000, channels, None, |x| x));
                        assert_eq!(tx.metrics.view().first_lost_frame, Some(frames as u64));
                    }
                }
            }
        }
    }

    #[test]
    fn rejected_large_callback_never_publishes_a_partial_prefix() {
        let (mut tx, mut rx) = channel(48_000, 1).unwrap();
        assert!(!tx.enqueue(&vec![1.; 96_001], 48_000, 1, None, |x| x));
        assert!(matches!(
            rx.recv_timeout(Duration::ZERO),
            Err(RecvTimeoutError::Disconnected)
        ));
        assert_eq!(tx.metrics.view().first_lost_frame, Some(0));
    }
}
