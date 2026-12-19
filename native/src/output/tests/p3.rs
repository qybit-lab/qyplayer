//! P3 host-only renderer controls and a reference FIFO independent of rtrb.
use super::*;
use std::collections::VecDeque;

// Force the scheduler to acknowledge a disconnect before this renderer poll
// finishes. Other host tests and half the P3 disconnects use normal scheduling.
static EARLY_PAUSE: AtomicBool = AtomicBool::new(false);

pub(crate) fn request_early_pause() {
    assert!(!EARLY_PAUSE.swap(true, AcqRel), "unconsumed disconnect");
}

pub(crate) fn sync_unplug_pause(ctl: &RenderControl) {
    if EARLY_PAUSE.swap(false, AcqRel) {
        let start = Instant::now();
        while !ctl.pause.load(Acquire) {
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "missing disconnect pause"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }
}

/// # Safety
/// Hold the mock device lock with a live renderer for the entire call.
pub(crate) unsafe fn interrupt(cookie: *const c_void, hint: i32) {
    qy_oh_interrupt(cookie, hint);
}

// P3-02 runs on a single thread with a reproducible sequence of operations.
const CAPACITY: usize = 4096;
const STEPS: usize = 4096;

#[derive(Default)]
struct Model {
    bytes: VecDeque<u8>,
    accepted: u64,
    discarded: u64,
    played: u64,
    misses: u64,
    missing_frames: u64,
}

impl Model {
    fn pull(&mut self, request: usize, stride: usize, blocked: bool, eof: bool) -> Vec<u8> {
        let wanted = if blocked { 0 } else { request / stride };
        let got = wanted.min(self.bytes.len() / stride);
        if !eof && got < wanted {
            self.misses += 1;
            self.missing_frames += (wanted - got) as u64;
        }
        self.played += got as u64;
        self.bytes.drain(..got * stride).collect()
    }
}

fn trace(format: DeviceFormat, stride: usize, seed: u32) -> u64 {
    let (mut producer, mut cb, ctl) = setup(&format);
    assert_eq!(cb.frame_bytes, stride);
    let mut model = Model::default();
    let mut random = seed;
    let mut generation = 1;
    let mut block = [0u8; CAPACITY + 256];
    let mut covered = [0; 16];
    for step in 0..STEPS {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        let op = (random % 16) as usize;
        covered[op] += 1;
        let n = (random >> 8) as usize % (CAPACITY / stride + 1);
        let context = || format!("stride={stride} seed={seed} step={step} op={op}");
        match op {
            0..=5 => {
                let wanted = if op == 0 { CAPACITY / stride + 1 } else { n };
                let offer = &mut block[..wanted * stride];
                // Both channels together identify the frame, including after a reset.
                for (offset, frame) in offer.chunks_exact_mut(stride).enumerate() {
                    let id = model.accepted + offset as u64;
                    frame.copy_from_slice(
                        &id.wrapping_mul(0x9e3779b97f4a7c15).to_le_bytes()[..stride],
                    );
                }
                let take = wanted.min((CAPACITY - model.bytes.len()) / stride);
                assert_eq!(producer.push_frames(offer).unwrap(), take, "{}", context());
                model.bytes.extend(&offer[..take * stride]);
                model.accepted += take as u64;
            }
            6 => {
                assert!(producer.push_frames(&block[..stride + 1]).is_err());
                let consumer = &mut cb.data.get_mut().as_mut().unwrap().consumer;
                assert!(reconfigure_for(&mut producer, consumer, &format, 1, generation).is_err());
            }
            7 => {
                // Keep the same allocation and deliberately leave old data queued.
                generation += 1;
                let consumer = &mut cb.data.get_mut().as_mut().unwrap().consumer;
                reconfigure_for(&mut producer, consumer, &format, 1, generation).unwrap();
                model.discarded += (model.bytes.len() / stride) as u64;
                model.bytes.clear();
            }
            _ => {
                let blocked = matches!(op, 8..=11);
                ctl.pause.store(op == 8, Release);
                ctl.stop.store(op == 9, Release);
                cb.device_lost.store(op == 10, Release);
                cb.interrupt.store(if op == 11 { 2 } else { 0 }, Release);
                let request = match op {
                    12 => stride - 1,
                    13 => CAPACITY + stride,
                    _ => n * stride + (random as usize % stride),
                };
                let expected = model.pull(request, stride, blocked, false);
                block.fill(0xa5);
                let got = qy_oh_write(
                    (&cb as *const Callback).cast(),
                    block[16..].as_mut_ptr(),
                    request as i32,
                );
                assert_eq!(got, expected.len() as i32, "{}", context());
                let end = 16 + expected.len();
                assert!(block[16..end] == expected, "PCM mismatch {}", context());
                assert!(
                    block[..16].iter().chain(&block[end..]).all(|&b| b == 0xa5),
                    "{}",
                    context()
                );
            }
        }
        let queued = model.bytes.len() / stride;
        let consumer = &cb.data.get_mut().as_ref().unwrap().consumer;
        assert_eq!(consumer.available_frames(), queued, "{}", context());
        assert_eq!(
            producer.free_frames(),
            CAPACITY / stride - queued,
            "{}",
            context()
        );
        assert_eq!(
            ctl.valid_frames.load(Acquire),
            model.played,
            "{}",
            context()
        );
        assert_eq!(
            ctl.underrun_events.load(Acquire),
            model.misses,
            "{}",
            context()
        );
        assert_eq!(
            ctl.underrun_frames.load(Acquire),
            model.missing_frames,
            "{}",
            context()
        );
    }
    assert!(covered.iter().all(|&count| count > 0));
    assert!(model.discarded > 0 && model.misses > 0 && model.played > 100_000);
    // Drain once at EOF, then ask again. Neither short write counts as starvation.
    ctl.pause.store(false, Release);
    ctl.stop.store(false, Release);
    cb.device_lost.store(false, Release);
    cb.interrupt.store(0, Release);
    ctl.eof.store(true, Release);
    for _ in 0..2 {
        let expected = model.pull(block.len(), stride, false, true);
        let got = qy_oh_write(
            (&cb as *const Callback).cast(),
            block.as_mut_ptr(),
            block.len() as i32,
        );
        assert_eq!(got as usize, expected.len());
        assert_eq!(&block[..expected.len()], expected);
    }
    assert_eq!(model.accepted, model.played + model.discarded);
    assert_eq!(ctl.underrun_events.load(Acquire), model.misses);
    assert_eq!(ctl.underrun_frames.load(Acquire), model.missing_frames);
    assert_eq!(cb.last_media_frame.load(Acquire), model.played);
    assert_eq!(cb.error.load(Acquire), 0);
    model.played
}

#[test]
fn callback_matches_reference_fifo() {
    let src = SourceFormat::new(96_000, 2, 16).unwrap();
    let seeds = [1, 0x31415926, 0xfeed1234, 0xf0a5b123];
    let formats: Vec<_> = candidates(src).collect();
    assert_eq!(formats.len(), 3);
    for (format, stride) in formats.into_iter().zip([4, 6, 8]) {
        let frames: u64 = seeds.iter().map(|&seed| trace(format, stride, seed)).sum();
        println!("P3-02 S{} {} {frames}", stride * 4, seeds.len() * STEPS);
    }
}
