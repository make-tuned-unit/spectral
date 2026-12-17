//! Synthetic replay for the session-level tracker. Run with
//! cargo run --release -p spectral-recognition --example centroid_latency -- 10000 160
use spectral_recognition::{Centroid, CentroidTracker, Cue, StreamEvent};
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let n: u16 = args.next().map(|s| s.parse().unwrap()).unwrap_or(10_000);
    let count: usize = args.next().map(|s| s.parse().unwrap()).unwrap_or(160);
    assert!((2..=14_000).contains(&n) && count > 0);
    let mut tracker = CentroidTracker::new(Default::default());
    let start = Instant::now();
    for i in 0..n {
        let unique = 1_000 + 4 * i;
        tracker.enroll(Centroid {
            segment_id: i.to_string(),
            wing: String::new(),
            dow: i % 7,
            hour: i % 8,
            peaks: [
                1,
                2 + i % 2,
                10 + i % 16,
                100 + i % 128,
                unique,
                unique + 1,
                unique + 2,
                unique + 3,
            ]
            .into_iter()
            .collect(),
        });
    }
    let cue = |i: u16, topics: [u16; 4]| {
        let [a, b, c, d] = topics;
        Cue([0, i % 7, i % 8, a, b, c, d, 1])
    };
    let lead = cue(0, [1, 1000, 1001, 0]);
    tracker.observe(&lead, true);
    tracker.observe(&lead, false);
    println!(
        "{n} routines, enrollment and first decision {:?}",
        start.elapsed()
    );

    for mode in ["unseen", "specific", "shared", "half-catalog", "repeat"] {
        let mut times = Vec::with_capacity(count);
        let mut edges = [0usize; 3];
        for tick in 0..count + 8 {
            let i = ((tick / 8 * 97) % n as usize) as u16;
            let step = (tick % 8) as u16;
            let topic = match mode {
                "unseen" => 60_000 + step,
                "specific" => 1_000 + 4 * i + step % 4,
                "shared" => 100 + (i + step) % 128,
                _ => 2 + i % 2,
            };
            // Force a fresh decision for each broad cue in half-catalog.
            // Repeat keeps identical topics and timing within each session.
            let at = if mode == "half-catalog" { i + step } else { i };
            let mut input = cue(at, [1, topic, topic, 0]);
            if mode == "specific" {
                // Alternate adjacent time buckets to force a new decision
                // even after all four of the routine's topics have arrived.
                input.0[2] ^= step % 2;
            }
            let start = Instant::now();
            let events = std::hint::black_box(tracker.observe(&input, step == 0));
            let elapsed = start.elapsed().as_nanos();
            if tick >= 8 {
                times.push(elapsed);
                for event in events {
                    edges[match event {
                        StreamEvent::LockAcquired { .. } => 0,
                        StreamEvent::LockTransferred { .. } => 1,
                        StreamEvent::LockLost { .. } => 2,
                    }] += 1;
                }
            }
        }
        times.sort_unstable();
        println!(
            "{mode} median {:.2} µs, p95 {:.2} µs, events {edges:?}",
            times[count / 2] as f64 / 1000.0,
            times[(count - 1) * 95 / 100] as f64 / 1000.0
        );
    }
}
