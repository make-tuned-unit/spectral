//! Small deterministic controls for the recognition review. No existing data is read.
//! Run with `cargo run -p spectral-graph --example recognition_review --features spectrogram-legacy`.
//! Outputs describe the current behavior so future fixes can be compared with the review.

use anyhow::{Context, Result};
use spectral_core::visibility::Visibility::Public;
use spectral_graph::brain::{Brain, BrainConfig, EntityPolicy, RememberOpts};
use spectral_recognition::{
    centroid_of, extract_landmarks, make_cue, minhash, CentroidTracker, Cue, RecognitionConfig,
    Segment, StreamTracker,
};

fn open(dir: &tempfile::TempDir, legacy: bool) -> Result<Brain> {
    let ontology_path = dir.path().join("ontology.toml");
    std::fs::write(&ontology_path, "version = 1\n")?;
    Ok(Brain::open(BrainConfig {
        data_dir: dir.path().into(),
        ontology_path,
        entity_policy: EntityPolicy::AutoCreate,
        enable_spectrogram: legacy,
        recurrence_feedback: true,
        ..Default::default()
    })?)
}

fn reversal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let brain = open(&dir, false)?;
    let stored = "We decided to approve the nightly ledger export to the backup volume after the finance review";
    let changed = "We decided not to approve the nightly ledger export to the backup volume after the finance review";
    let first = brain.remember("approved", stored, Public)?;
    let r = brain.encounter(changed, Public, 1)?;
    let verdict = r.recognition.context("missing recognition signal")?;
    let log = brain.remember("withheld", changed, Public)?;
    println!(
        "Negated decision: {:?}, familiarity {:.3}, history {:?}, credited original {}",
        verdict.verdict,
        verdict.familiarity,
        r.history.map(|h| h.basis),
        log.recurrence
            .is_some_and(|e| e.matched_memory_id == first.memory_id)
    );
    Ok(())
}

fn mixed_sources() -> Result<()> {
    let query = "amber birch cedar dawn elm frost grape hazel iris jade kelp lime maple nutmeg oak pine quartz rose sage thyme";
    let tokens: Vec<_> = query.split_whitespace().collect();
    let candidate = tokens[..11].join(" ");
    // A long list of identifiers fills the second row's landmark slots.
    // Its trailing text can still match the independent shingle channel.
    let ids = (1..=32)
        .map(|i| format!("ID{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let width = RecognitionConfig::default().minhash.shingle;
    let probe = minhash::shingle_set(query, width);
    for tail in [&tokens[6..17].join(" "), &tokens[6..].join(" ")] {
        let dir = tempfile::tempdir()?;
        let b = open(&dir, false)?;
        let a = b.remember("A", &candidate, Public)?;
        let other = format!("{ids} {tail}");
        b.remember("B", &other, Public)?;
        let r = b.encounter(query, Public, 0)?;
        let signal = r.recognition.context("missing recognition signal")?;
        let best = signal.traces.first().context("missing candidate")?;
        let similarity = |s| minhash::containment(&probe, &minhash::shingle_set(s, width));
        println!("A wins {}, A score {:.3}, A coverage {:.3}, A/B containment {:.3}/{:.3}, familiarity {:.3}, verdict {:?}, history {:?}",
            best.memory_id == a.memory_id, best.score, best.coverage, similarity(&candidate),
            similarity(&other), signal.familiarity, signal.verdict, r.history.map(|h| h.prior.key));
    }
    Ok(())
}

fn provenance() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let b = open(&dir, false)?;
    let store = |key: &str, text: &str, session: &str| {
        b.remember_with(
            key,
            text,
            RememberOpts {
                visibility: Public,
                session_id: Some(session.into()),
                episode_id: Some(session.into()),
                ..Default::default()
            },
        )
    };
    let text = "Robin manages the ledger export";
    let first = store("original", text, "Monday")?;
    let copy = store("copy", text, "Tuesday")?;
    let peer = store("other", "The building is open on weekends", "Monday")?;
    b.assert_typed_from(
        &first.memory_id,
        ("person", "Robin"),
        "manages",
        ("task", "ledger export"),
        1.0,
        Public,
    )?;
    println!(
        "Triples after asserting from original only: original {}, copy {}",
        b.triples_from_memory(&first.memory_id)?.len(),
        b.triples_from_memory(&copy.memory_id)?.len(),
    );
    let pairs = b.rebuild_co_retrieval_index_for_methods(&[
        spectral_ingest::TURN_EVENT_METHOD_PREFIX.to_owned(),
    ])?;
    println!(
        "Turn-filtered rebuild: retrieval events {}, pairs {pairs}, session peer recommended {}",
        b.count_retrieval_events()?,
        b.recommend(&first.memory_id, 1, 1)?
            .iter()
            .any(|r| r.memory_id == peer.memory_id),
    );
    Ok(())
}

fn routine() {
    let mut t = CentroidTracker::new(Default::default());
    for (name, day, hour, topic) in [("payroll", 1, 9, "payroll"), ("garden", 4, 18, "orchid")] {
        let cue = make_cue(name, day, hour, &[topic], 80);
        t.enroll(centroid_of(&Segment {
            id: name.into(),
            wing: name.into(),
            cues: vec![cue; 3],
        }));
    }
    for topic in ["violin", "sonata"] {
        println!(
            "Unrelated cue {topic}: {:?}",
            t.observe(&make_cue("music", 1, 9, &[topic], 80), false)
        );
    }
}

#[cfg(feature = "spectrogram-legacy")]
#[allow(deprecated)]
fn shape() -> Result<()> {
    use spectral_core::visibility::Visibility::Private;
    use spectral_spectrogram::{dimensions, matching::MatchTolerances, ActionType};
    let dir = tempfile::tempdir()?;
    let b = open(&dir, true)?;
    let seed = "We decided to move the ledger export to Tuesday";
    let other = "We decided to move the garden picnic to Thursday";
    let opposite = "We decided against moving the ledger export to Tuesday";
    let save = |key: &str, text: &str, visibility| {
        b.remember_with(
            key,
            text,
            RememberOpts {
                wing: Some(key.to_owned()),
                visibility,
                ..Default::default()
            },
        )
    };
    let origin = save("ledger", seed, Public)?;
    save("garden", other, Public)?;
    save("reversed", opposite, Public)?;
    for (id, score) in b.resonant_memory_ids(&[origin.memory_id], 5, &MatchTolerances::default())? {
        let m = b.get_memory(&id)?.context("missing resonant memory")?;
        println!(
            "Shape match {} {:.3}, polarity {:.1}",
            m.key,
            score,
            dimensions::decision_polarity(&m.content, ActionType::Decision)
        );
    }
    for s in [
        "We decided today",
        "We decided now",
        "The membership expires",
    ] {
        let action = dimensions::action_type(s);
        println!(
            "Classifier {s:?} {action} {:.1}",
            dimensions::decision_polarity(s, action)
        );
    }
    save(
        "garden",
        "We decided to move the garden picnic indoors",
        Public,
    )?;
    // Compare the same public request before and after adding a private twin.
    let top = || -> Result<Vec<String>> {
        let result = b.recall_cross_wing("ledger export Tuesday", Public, 1)?;
        println!("Public seed {:?}", result.seed_memory.map(|m| m.key));
        Ok(result
            .resonant_memories
            .into_iter()
            .map(|m| m.memory.key)
            .collect())
    };
    println!("Public top 1 before {:?}", top()?);
    save("private", seed, Private)?;
    println!("Public top 1 after {:?}", top()?);
    Ok(())
}

// Both reference routines end with the same observation. Only the order of
// the preceding five cues can distinguish them. Replay all 5! orders.
const A: [usize; 6] = [0, 1, 2, 3, 4, 5];
const B: [usize; 6] = [4, 3, 2, 1, 0, 5];

fn permutations(order: &mut [usize; 6], index: usize, visit: &mut impl FnMut(&[usize; 6])) {
    if index == 5 {
        visit(order);
        return;
    }
    for i in index..5 {
        order.swap(i, index);
        permutations(order, index + 1, visit);
        order.swap(i, index);
    }
}

fn replay(label: &str, catalog: [Cue; 6], live: [Cue; 6]) {
    let mut other = 0;
    let mut acquired = 0;
    let mut held = 0;
    let mut early = 0;
    let mut correct = 0;
    let mut order = A;
    permutations(&mut order, 0, &mut |pattern| {
        let mut paths = StreamTracker::new(Default::default());
        let mut sessions = CentroidTracker::new(Default::default());
        for (id, reference) in [("A", A), ("B", B)] {
            let segment = Segment {
                id: id.into(),
                wing: "ops".into(),
                cues: reference.iter().map(|&i| catalog[i]).collect(),
            };
            sessions.enroll(centroid_of(&segment));
            paths.enroll_segment(segment);
        }
        let mut first_lock = None;
        for (step, &i) in pattern.iter().enumerate() {
            sessions.observe(&live[i], step == 0);
            paths.observe(&live[i]);
            if let (None, Some((id, offset))) = (&first_lock, paths.current_lock()) {
                first_lock = Some((id.to_owned(), step + 1, offset));
            }
        }
        let current = paths.current_lock().map(|(id, _)| id);
        if *pattern == A || *pattern == B {
            let name = if *pattern == A { "A" } else { "B" };
            println!("{label} {name} — first lock (path, cue, offset) {first_lock:?}, final path {current:?}, final centroid {:?}",
                sessions.current_lock().map(|c| &c.segment_id));
        } else {
            other += 1;
            acquired += usize::from(first_lock.is_some());
            held += usize::from(current.is_some());
            // Score only the first lock. Exclude the fixed last cue and
            // references with no next step. The tracker never sees the future.
            if let Some((id, seen, offset)) = first_lock {
                let reference = if id == "A" { A } else { B };
                if seen < 5 && offset < reference.len() {
                    early += 1;
                    correct += usize::from(reference[offset] == pattern[seen]);
                }
            }
        }
    });
    println!("{label} — {other} other orders, {acquired} ever locked, {held} locked at end");
    if early > 0 {
        println!("  Correct next steps at the first early lock on other orders: {correct}/{early}");
    }
}

fn lexical(wing: &str, line: &str) -> Cue {
    let peaks = extract_landmarks(line, &RecognitionConfig::default());
    let keys: Vec<_> = peaks.iter().map(|p| p.key.as_str()).collect();
    make_cue(wing, 4, 9, &keys, line.len())
}

// Experimental encoding. The tracker usually receives content landmarks.
// Here we change just the topic input to Spectrogram's action type.
#[cfg(feature = "spectrogram-legacy")]
fn cross_project() {
    use spectral_spectrogram::dimensions::action_type;
    let ops = [
        "Queue depth doubled",
        "We noticed a blocked worker",
        "We decided to change the batch size",
        "Implement smaller batches",
        "Considering a longer timeout",
        "We recommend keeping the rollback plan",
    ];
    let garden = [
        "The roses wilted",
        "I discovered dry soil",
        "I chose a shady location",
        "Build a trellis",
        "Thinking about mulch",
        "I suggest watering at dawn",
    ];
    let phase = |wing: &str, s: &str| make_cue(wing, 4, 9, &[action_type(s).as_str()], s.len());
    println!(
        "Ops and garden actions {:?} / {:?}",
        ops.map(action_type),
        garden.map(action_type)
    );
    replay(
        "Cross-project landmarks",
        ops.map(|s| lexical("ops", s)),
        garden.map(|s| lexical("garden", s)),
    );
    replay(
        "Cross-project actions",
        ops.map(|s| phase("ops", s)),
        garden.map(|s| phase("garden", s)),
    );
    replay(
        "Cross-project actions at a different time",
        ops.map(|s| phase("ops", s)),
        garden.map(|s| make_cue("garden", 2, 18, &[action_type(s).as_str()], s.len())),
    );
}

// Identical sets of observations, different order and different continuations.
// Both references have the same time, wing and length buckets.
fn order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let b = open(&dir, false)?;
    let lines = [
        "Inventory collectors counted the warehouse cartons",
        "Quarterly finance worksheets opened for reconciliation",
        "Auditors submitted expense receipts for approval",
        "Manifest checksums verified against local archives",
        "Remote backups copied to encrypted storage",
        "The scheduled job stopped because the volume was full",
    ];
    for (id, day, order, action) in [
        ("A", 1, A, "Removed old backup archives"),
        ("B", 8, B, "Increased the warehouse volume quota"),
    ] {
        for (step, text) in order.iter().map(|&i| lines[i]).chain([action]).enumerate() {
            b.remember_with(
                &format!("{id}-{step}"),
                text,
                RememberOpts {
                    wing: Some("ops".into()),
                    episode_id: Some(id.into()),
                    visibility: Public,
                    created_at: Some(format!("2026-01-0{day}T09:{step:02}:00Z").parse()?),
                    ..Default::default()
                },
            )?;
        }
    }
    let independent: Vec<_> = b
        .recognize_observations(&lines, Public)?
        .into_iter()
        .map(|r| r.verdict)
        .collect();
    println!("Independent verdicts {independent:?}");
    let h = b
        .encounter(lines[5], Public, 1)?
        .history
        .context("missing exact encounter")?;
    println!(
        "Latest exact {:?} {} -> {}",
        h.basis,
        h.prior.key,
        h.following.first().context("missing continuation")?.content
    );
    let cues = lines.map(|s| lexical("ops", s));
    replay("Within-project landmarks", cues, cues);
    let context = spectral_graph::RecognitionContext::empty();
    let mut patterns = Vec::new();
    let mut order = A;
    permutations(&mut order, 0, &mut |p| patterns.push(*p));
    let mut incorrect = 0;
    for &pattern in &patterns {
        let observed = pattern.map(|i| lines[i]);
        let result = b.recognize_sequence(&observed, Public, &context, 1)?;
        if pattern == A || pattern == B {
            let expected = if pattern == A { "A" } else { "B" };
            let hit = result.context("missing ordered match")?;
            let next = hit.following.first().context("missing outcome")?;
            anyhow::ensure!(next.key == format!("{expected}-6"));
            println!("Ordered evidence {expected} -> {}", next.content);
        } else {
            incorrect += usize::from(result.is_some());
        }
    }
    println!("Ordered evidence on other full windows: {incorrect}/118");
    anyhow::ensure!(incorrect == 0);
    // Dropping the first element of each permutation enumerates every
    // ordering of four of the five clues, with the final alert held fixed.
    // Derive ground truth from the two stored orders alone.
    let (mut contiguous, mut recovered, mut rejected) = (0, 0, 0);
    for pattern in patterns {
        let observed = pattern[1..].iter().map(|&i| lines[i]).collect::<Vec<_>>();
        let expected = [("A", A), ("B", B)].into_iter().find_map(|(id, order)| {
            let mut reference = order.to_vec();
            let gap = reference.iter().position(|&i| i == pattern[0])?;
            reference.remove(gap);
            (reference == pattern[1..]).then_some((id, gap))
        });
        let result = b.recognize_situation(&observed, Public, &context, 1)?;
        match (expected, result.sequence, result.completion) {
            (Some((id, 0)), Some(run), None) => {
                anyhow::ensure!(run.following[0].key == format!("{id}-6"));
                contiguous += 1;
            }
            (Some((id, gap)), None, Some(run)) => {
                anyhow::ensure!(gap > 0 && run.before_observation == gap);
                anyhow::ensure!(run.missing.key == format!("{id}-{gap}"));
                anyhow::ensure!(run.following[0].key == format!("{id}-6"));
                recovered += 1;
            }
            (None, None, None) => rejected += 1,
            _ => anyhow::bail!("unexpected partial alignment for {pattern:?}"),
        }
    }
    println!(
        "Partial windows: {contiguous} consecutive, {recovered} completed, {rejected} abstentions"
    );
    anyhow::ensure!((contiguous, recovered, rejected) == (2, 8, 110));
    // Is the continuation later than this particular revision?
    let correction = "Revised inventory process requires the new finance workbook";
    b.remember_with(
        "A-5",
        correction,
        RememberOpts {
            visibility: Public,
            episode_id: Some("corrections".into()),
            created_at: Some("2026-02-01T09:00:00Z".parse()?),
            ..Default::default()
        },
    )?;
    let edited = b.encounter(correction, Public, 1)?.history;
    println!(
        "February edit stored at {:?}, followed by {:?}",
        edited.as_ref().and_then(|h| h.prior.created_at.as_deref()),
        edited
            .as_ref()
            .and_then(|h| h.following.first())
            .map(|r| r.key.as_str())
    );
    Ok(())
}

fn main() -> Result<()> {
    reversal()?;
    mixed_sources()?;
    provenance()?;
    routine();
    order()?;
    #[cfg(feature = "spectrogram-legacy")]
    {
        shape()?;
        cross_project();
    }
    Ok(())
}
