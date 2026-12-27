//! Drive the production callback ring with wall-clock stalls and unique sample IDs.
//! Built by verify_synthetic_capture.py using the project's debug dependencies.
#[allow(dead_code)]
#[path = "../crates/loppi-core/src/capture.rs"]
mod capture;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

struct Audit;
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
#[global_allocator]
static ALLOCATOR: Audit = Audit;

unsafe impl GlobalAlloc for Audit {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

const SIZES: [usize; 5] = [64, 128, 256, 480, 1024];
fn run(pattern: usize, pause_ms: usize, channels: usize) {
    let (mut tx, mut rx) = capture::channel(48000, channels).unwrap();
    let mut buffer = [0.0; 2048];
    let mut frames = 0;
    let mut callbacks = 0;
    let mut rejected = 0;
    let at = Instant::now();
    let base = channels * 1000000;
    while frames < pause_ms * 48 {
        let count = SIZES.get(pattern).copied().unwrap_or(SIZES[callbacks % 5]);
        let samples = &mut buffer[..count * channels];
        for (i, sample) in samples.iter_mut().enumerate() {
            *sample = (base + frames * channels + i) as f32;
        }
        // Keep the consumer paused while complete callbacks arrive in real time.
        let due = at + Duration::from_nanos((frames + count) as u64 * 1000000000 / 48000);
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let before = ALLOCATIONS.load(Relaxed);
        let ok = tx.enqueue(
            samples,
            48000,
            channels,
            Some(frames as i64 * 1000000 / 48),
            |x| x,
        );
        assert_eq!(ALLOCATIONS.load(Relaxed), before);
        callbacks += 1;
        if !ok {
            assert!(frames + count > 96000);
            rejected = count;
            break;
        }
        frames += count;
    }
    let paused_us = at.elapsed().as_micros();
    let metrics = tx.metrics().view();
    assert_eq!(metrics.capacity_ms, 2000);
    assert!(metrics.pcm_bytes <= 8 * 1024 * 1024);
    assert!(metrics.descriptor_bytes <= 256 * 1024);
    assert_eq!(metrics.callback_frames as usize, frames + rejected);
    assert_eq!(metrics.dropped_frames as usize, rejected);
    if pause_ms > 2000 {
        assert_eq!(metrics.first_lost_frame, Some(frames as u64));
        assert!(rejected > 0 && frames >= 93 * 1024);
    } else {
        assert!(frames >= pause_ms * 48 && rejected == 0 && !rx.overflowed());
        assert!(paused_us >= pause_ms as u128 * 1000);
    }
    let mut read = 0;
    while let Ok(packet) = rx.recv_timeout(Duration::ZERO) {
        assert_eq!(
            packet.sample_start_ns,
            Some((read / channels) as i64 * 1000000 / 48)
        );
        assert_eq!((packet.rate, packet.channels), (48000, channels));
        for &value in &packet.samples {
            assert_eq!(value, (base + read) as f32);
            read += 1;
        }
        rx.recycle(packet);
    }
    assert_eq!(read, frames * channels);
    assert_eq!(tx.metrics().view().queued_ms, 0);
    if rejected > 0 {
        assert!(!tx.enqueue(&buffer[..channels * 64], 48000, channels, None, |x| x));
        assert_eq!(tx.metrics().view().first_lost_frame, Some(frames as u64));
    }
    println!(
        "{channels},{},{pause_ms},{paused_us},{callbacks},{frames},{read},{rejected},{},{},{},{},{},0",
        SIZES.get(pattern).copied().unwrap_or(0),
        metrics.first_lost_frame.map_or(-1, |f| f as i64),
        metrics.pcm_bytes,
        metrics.descriptor_bytes,
        metrics.callback_max_ns,
        metrics.callback_deadline_misses
    );
}
fn main() {
    println!(
        "channels,size_0_mixed,pause_ms,wall_us,callbacks,frames,verified_samples,rejected_frames,first_lost_or_minus_one,pcm_bytes,metadata_bytes,callback_max_ns,deadline_misses,callback_allocations"
    );
    for channels in 1..=2 {
        for pattern in 0..=5 {
            for pause_ms in [100, 250, 500, 1000, 1984, 2100] {
                if pause_ms != 1984 || pattern == 4 {
                    run(pattern, pause_ms, channels);
                }
            }
        }
    }
}
