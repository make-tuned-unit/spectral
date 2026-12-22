//! A retained score is evidence from the past. Only a fresh match can
//! establish that a routine is still happening.
use spectral_recognition::{Cue, Segment, StreamConfig, StreamEvent, StreamTracker};

fn cue(topic: u16) -> Cue {
    Cue([1, 3, 4, 0, 0, 0, topic, 1])
}

fn enroll(tracker: &mut StreamTracker, id: &str, topics: impl IntoIterator<Item = u16>) {
    tracker.enroll_segment(Segment {
        id: id.into(),
        wing: "work".into(),
        cues: topics.into_iter().map(cue).collect(),
    });
}

#[test]
fn ending_one_of_two_matching_paths_does_not_make_a_miss_evidence_for_the_other() {
    let mut tracker = StreamTracker::new(Default::default());
    enroll(&mut tracker, "short", 1..=8);
    enroll(&mut tracker, "long", 1..=10);
    for topic in 1..=8 {
        assert!(tracker.observe(&cue(topic)).is_empty());
    }
    assert!(tracker.observe(&cue(99)).is_empty());
    assert!(tracker.current_lock().is_none());
    // Resuming after an interruption supplies the missing evidence.
    assert!(matches!(
        &tracker.observe(&cue(9))[..],
        [StreamEvent::LockAcquired { segment_id, offset: 9, .. }] if segment_id == "long"
    ));
}

#[test]
fn a_strong_lock_still_expires_after_the_configured_number_of_misses() {
    let mut tracker = StreamTracker::new(Default::default());
    enroll(&mut tracker, "long", 1..=16);
    for topic in 1..=12 {
        tracker.observe(&cue(topic));
    }
    assert_eq!(tracker.current_lock(), Some(("long", 12)));
    for topic in [90, 91] {
        assert!(tracker.observe(&cue(topic)).is_empty());
        assert_eq!(tracker.current_lock(), Some(("long", 12)));
    }
    assert_eq!(
        tracker.observe(&cue(92)),
        [StreamEvent::LockLost {
            segment_id: "long".into(),
            at_offset: 12
        }]
    );
    assert!(tracker.current_lock().is_none());
    assert!(tracker.observe(&cue(93)).is_empty());
}

#[test]
fn a_capacity_limit_cannot_select_between_equally_supported_paths() {
    for order in [["a", "b"], ["b", "a"]] {
        let mut tracker = StreamTracker::new(StreamConfig {
            max_suspects: 1,
            ..Default::default()
        });
        for id in order {
            enroll(&mut tracker, id, 1..=8);
        }
        enroll(&mut tracker, "other", 11..=16);
        for topic in 1..=8 {
            assert!(tracker.observe(&cue(topic)).is_empty(), "topic {topic}");
        }
        assert!(tracker.current_lock().is_none());
        for topic in 11..=16 {
            tracker.observe(&cue(topic));
        }
        assert_eq!(tracker.current_lock(), Some(("other", 6)));
    }
}

#[test]
fn a_crowded_prefix_leaves_room_for_a_distinctive_continuation() {
    let mut tracker = StreamTracker::new(Default::default());
    // More shared positions than the default 512 live hypotheses. Keeping
    // just the earliest 512 would crowd out the late routine's first seed.
    let suffix = |i: u16| (0..4).map(move |j| 5 + 4 * i + j);
    for i in 0..1_000 {
        enroll(&mut tracker, &i.to_string(), (1..=4).chain(suffix(i)));
    }
    for topic in 1..=4 {
        assert!(tracker.observe(&cue(topic)).is_empty());
    }
    for topic in suffix(999) {
        tracker.observe(&cue(topic));
    }
    assert_eq!(tracker.current_lock(), Some(("999", 8)));
}

#[test]
fn a_discarded_competitor_still_counts_against_the_lead() {
    let mut tracker = StreamTracker::new(StreamConfig {
        max_suspects: 1,
        seed: 8.0,
        ..Default::default()
    });
    enroll(&mut tracker, "best", [1]);
    let mut other = cue(1);
    other.0[1] += 1; // four shared fields instead of five
    tracker.enroll_segment(Segment {
        id: "runner-up".into(),
        wing: "work".into(),
        cues: vec![other],
    });
    enroll(&mut tracker, "unrelated", [2]);
    // Scores 2.5 and 2.0. Both clear the threshold, but the 1.4x margin fails.
    assert!(tracker.observe(&cue(1)).is_empty());
    assert!(tracker.current_lock().is_none());
}

#[test]
fn a_topic_repeated_in_several_peak_slots_gets_one_vote() {
    let mut tracker = StreamTracker::new(StreamConfig {
        min_shared_fields: 6,
        ..Default::default()
    });
    enroll(&mut tracker, "routine", 1..=8);
    for v in 1..=8 {
        let duplicated = Cue([1, 3, 4, v, v, v, v, 1]);
        assert!(tracker.observe(&duplicated).is_empty());
    }
    assert!(tracker.current_lock().is_none());
}

#[test]
fn a_lock_cannot_jump_to_an_arbitrary_copy_of_a_repeated_passage() {
    let mut tracker = StreamTracker::new(Default::default());
    enroll(
        &mut tracker,
        "run",
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 7, 8, 9, 11],
    );
    for topic in 1..=4 {
        tracker.observe(&cue(topic));
    }
    assert_eq!(tracker.current_lock(), Some(("run", 4)));
    for topic in [7, 8] {
        assert!(tracker.observe(&cue(topic)).is_empty());
        assert_eq!(tracker.current_lock(), Some(("run", 4)));
    }
    // Two equally supported histories have different successors. Neither
    // follows the active position, even allowing the one skipped step.
    assert_eq!(
        tracker.observe(&cue(9)),
        [StreamEvent::LockLost {
            segment_id: "run".into(),
            at_offset: 4,
        }]
    );
    assert_eq!(tracker.current_lock(), None);
    assert!(matches!(
        &tracker.observe(&cue(11))[..],
        [StreamEvent::LockAcquired { offset: 14, .. }]
    ));
}

#[test]
fn a_decisive_restart_in_the_same_record_is_an_edge() {
    let mut tracker = StreamTracker::new(Default::default());
    enroll(&mut tracker, "run", 1..=12);
    for topic in 1..=5 {
        tracker.observe(&cue(topic));
    }
    assert_eq!(tracker.current_lock(), Some(("run", 5)));
    for topic in [1, 2] {
        assert!(tracker.observe(&cue(topic)).is_empty());
    }
    let edge = tracker.observe(&cue(3));
    assert!(
        matches!(
            &edge[..],
            [
                StreamEvent::LockLost { at_offset: 5, .. },
                StreamEvent::LockAcquired { offset: 3, .. }
            ]
        ),
        "{edge:?}"
    );
    assert_eq!(tracker.current_lock(), Some(("run", 3)));
}

#[test]
fn a_real_skip_and_a_brief_interruption_still_advance_silently() {
    let mut tracker = StreamTracker::new(Default::default());
    enroll(&mut tracker, "run", 1..=10);
    for topic in 1..=4 {
        tracker.observe(&cue(topic));
    }
    assert!(tracker.observe(&cue(6)).is_empty());
    assert_eq!(tracker.current_lock(), Some(("run", 6)));
    assert!(tracker.observe(&cue(17)).is_empty());
    assert_eq!(tracker.current_lock(), Some(("run", 6)));
    assert!(tracker.observe(&cue(7)).is_empty());
    assert_eq!(tracker.current_lock(), Some(("run", 7)));
}

#[test]
fn reusing_a_text_never_copies_a_historical_clock_or_wing() {
    use spectral_recognition::make_cue;
    let peaks = ["alpha", "beta", "charlie", "delta", "echo"];
    for n in 0..=5 {
        for bytes in [0, 120, 121, 400, 401, 1200, 1201, usize::MAX] {
            let first = make_cue("prior", 0, 0, &peaks[..n], bytes);
            for (day, hour) in [(6, 23), (12, 4), (0, 0)] {
                assert_eq!(
                    first.in_context("live", day, hour),
                    make_cue("live", day, hour, &peaks[..n], bytes)
                );
            }
        }
    }
}

#[test]
fn topic_order_and_duplicates_cannot_dilute_or_multiply_the_strongest_seed() {
    // 10 occurs everywhere, 20 in two routines and 30 only in the target.
    // The target shares four structural fields and three distinct topics.
    // A duplicate is never an eighth vote.
    let observations = [
        [10, 20, 30, 30],
        [30, 20, 10, 0],
        [20, 30, 30, 10],
        [10, 10, 30, 20],
    ];
    for capacity in [1, 2, 512] {
        for [a, b, c, d] in observations {
            for reverse in [false, true] {
                let mut tracker = StreamTracker::new(StreamConfig {
                    seed: 1.0,
                    lock_threshold: 0.8,
                    max_suspects: capacity,
                    ..Default::default()
                });
                let mut segments = [
                    ("target", [10, 20, 30, 30]),
                    ("near", [20, 10, 20, 10]),
                    ("other", [10, 40, 0, 0]),
                    ("last", [10, 0, 0, 0]),
                ];
                if reverse {
                    segments.reverse();
                }
                for (id, [i, j, k, l]) in segments {
                    tracker.enroll_segment(Segment {
                        id: id.into(),
                        wing: "work".into(),
                        cues: vec![Cue([1, 3, 4, i, j, k, l, 1])],
                    });
                }
                let events = tracker.observe(&Cue([1, 3, 4, a, b, c, d, 1]));
                assert_eq!(
                    events,
                    [StreamEvent::LockAcquired {
                        segment_id: "target".into(),
                        offset: 1,
                        score: 7.0 / 8.0,
                    }]
                );
            }
        }
    }
}
