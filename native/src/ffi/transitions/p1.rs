//! Host-only endurance driver. The release script checks the resource samples
//! from this isolated process and rejects missing or incomplete runs.
use super::*;
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

const RATE: usize = 96_000;
const FRAMES: usize = 60 * RATE;
const BLOCK: usize = 9600;
const STRIDE: usize = 6;

fn ramp(first: usize, pcm: &mut [u8]) {
    for (offset, pair) in pcm.as_chunks_mut::<STRIDE>().0.iter_mut().enumerate() {
        let n = (first + offset) as i32;
        pair[..3].copy_from_slice(&(n * 3 - 7_000_000).to_le_bytes()[..3]);
        pair[3..].copy_from_slice(&(6_000_001 - n * 5).to_le_bytes()[..3]);
    }
}

fn minute_of_flac() {
    let mut child = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "s24le",
            "-ar",
            "96000",
            "-ac",
            "2",
            "-i",
            "pipe:0",
            "-compression_level",
            "1",
            "-f",
            "flac",
        ])
        .arg(test_path(0))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stdin.take().unwrap();
    let mut block = vec![0; BLOCK * STRIDE];
    for first in (0..FRAMES).step_by(BLOCK) {
        ramp(first, &mut block);
        pipe.write_all(&block).unwrap();
    }
    drop(pipe);
    assert!(child.wait().unwrap().success());
}

fn rss_kib() -> usize {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        let rss = status
            .lines()
            .find(|line| line.starts_with("VmRSS:"))
            .unwrap();
        return rss.split_whitespace().nth(1).unwrap().parse().unwrap();
    }
    let ps = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    assert!(ps.status.success());
    std::str::from_utf8(&ps.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
#[ignore = "run in a fresh process by tools/fidelity.py"]
fn high_resolution_endurance() {
    let _fixture = Fixture::start();
    minute_of_flac();
    let mut log = File::create("endurance.csv").unwrap();
    writeln!(log, "round,frames,underruns,rss_kib,open_fds,elapsed_ms").unwrap();
    let start = Instant::now();
    let mut reference = vec![0; BLOCK * STRIDE];
    let mut bytes = vec![0; BLOCK * STRIDE];
    qy_command(7, 1);
    for round in 1..=60 {
        qy_play(100 + round, 1, 0);
        let mut checked = 0;
        let mut last_progress = Instant::now();
        loop {
            let mut d = DRIVER.lock().unwrap();
            // Advance virtual time only when a full block is ready. The P0
            // deadline test separately exercises wall-clock callback jitter.
            // SAFETY: the driver lock excludes close and concurrent callbacks.
            if d.running
                && checked < FRAMES
                && unsafe { crate::output::tests::available_frames(d.cookie as *const c_void) }
                    >= BLOCK
            {
                assert_eq!((d.rate, d.stride), (RATE as i32, STRIDE));
                d.pull(&mut bytes, BLOCK);
                let block = &mut d.streams.last_mut().unwrap().1;
                ramp(checked, &mut reference);
                assert!(
                    block == &reference,
                    "PCM mismatch: round {round}, block starting at {checked}"
                );
                block.clear();
                checked += BLOCK;
                last_progress = Instant::now();
                continue;
            }
            drop(d);
            if snapshot().running == 0 {
                break;
            }
            assert!(
                last_progress.elapsed() < Duration::from_secs(10),
                "stalled at {checked}"
            );
            std::thread::sleep(Duration::from_micros(200));
        }
        let end = snapshot();
        assert_eq!(
            (checked, end.skipped, end.underruns, end.notice_seq),
            (FRAMES, 0, 0., 0)
        );
        assert!(Player::global().shared.lock().error.is_empty());
        let streams = std::mem::take(&mut DRIVER.lock().unwrap().streams);
        assert_eq!(streams.len(), 1);
        HISTORY.lock().unwrap().clear();
        RESOLVED.lock().unwrap().clear();
        let fds = fs::read_dir("/dev/fd").unwrap().count();
        writeln!(
            log,
            "{round},{checked},{},{},{fds},{}",
            end.underruns,
            rss_kib(),
            start.elapsed().as_millis()
        )
        .unwrap();
    }
}
