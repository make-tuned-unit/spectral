//! An answer is gathered for some milliseconds. A write that lands meanwhile
//! ends it, and the question has to be asked again. With several agents on
//! one brain a write is nearly always under way, so a question could lose
//! this race forever. A write therefore waits before it takes any lock, until
//! the questions that are being asked again by then have their answers. It
//! does not wait for later questions, and it waits half a second at most. The
//! next write waits anew, on the same thread too, and so does every note of
//! a batch. A call that writes in several steps waits once, before the first.
//! A save waits after the caller's own work, such as a summary or an
//! extraction, and before it prepares the note: what it prepares depends on
//! what is stored. A thread that is itself asking never waits.
use super::{Brain, Error};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// Another program does not wait for this one, and an embedder may write
/// while it serves the question. So neither side waits forever.
const PATIENCE: Duration = Duration::from_millis(500);

/// Writes already under way end the first of these, even in a brain so large
/// that one try outlasts [`PATIENCE`].
const TRIES: u32 = 5;

#[derive(Default)]
struct Asking {
    next: u64,
    questions: Vec<(u64, ThreadId)>,
    #[cfg(test)]
    gave_way: usize,
}

#[derive(Default)]
pub(super) struct Again {
    asking: Mutex<Asking>,
    answered: Condvar,
}

struct Question<'a>(&'a Again, u64);

impl Again {
    fn asking(&self) -> MutexGuard<'_, Asking> {
        self.asking.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ask(&self) -> Question<'_> {
        let mut asking = self.asking();
        let number = asking.next;
        asking.next += 1;
        asking.questions.push((number, std::thread::current().id()));
        Question(self, number)
    }

    /// Wait before a write, while it holds no lock.
    pub(super) fn give_way(&self) {
        let mut asking = self.asking();
        #[cfg(test)]
        {
            asking.gave_way += 1;
        }
        if asking.questions.is_empty() {
            return;
        }
        let me = std::thread::current().id();
        if asking.questions.iter().any(|&(_, thread)| thread == me) {
            return;
        }
        let (start, later) = (Instant::now(), asking.next);
        while asking.questions.iter().any(|&(number, _)| number < later) {
            let Some(left) = PATIENCE.checked_sub(start.elapsed()) else {
                break;
            };
            let waited = self.answered.wait_timeout(asking, left);
            asking = waited.unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

impl Drop for Question<'_> {
    fn drop(&mut self) {
        self.0.asking().questions.retain(|q| q.0 != self.1);
        self.0.answered.notify_all();
    }
}

impl Brain {
    /// For a save, each note of a batch, and a write outside the brain
    /// module. The others go through `ensure_writable`.
    pub(crate) fn give_way(&self) {
        self.again.give_way();
    }

    /// Repeat `ask` while writes land in the middle of it. It must record
    /// nothing before it returns [`Error::Changed`].
    #[doc(hidden)]
    pub fn settled<T>(&self, mut ask: impl FnMut() -> Result<T, Error>) -> Result<T, Error> {
        match ask() {
            Err(Error::Changed(_)) => {}
            answer => return answer,
        }
        let _question = self.again.ask();
        let (start, mut tries) = (Instant::now(), 1);
        loop {
            match ask() {
                Err(Error::Changed(_)) if tries < TRIES || start.elapsed() < PATIENCE => {
                    std::thread::sleep(Duration::from_millis(1 << tries.min(5)));
                    tries += 1;
                }
                answer => return answer,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::{BrainConfig, IngestTextOpts, RememberOpts};
    use spectral_cascade::RecognitionContext;
    use spectral_core::visibility::Visibility::Private;
    use spectral_ingest::CompactionTier::HourlyRollup;
    use spectral_recognition::RecognitionStore as _;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    fn brain(config: BrainConfig) -> (tempfile::TempDir, Brain) {
        let dir = tempfile::tempdir().unwrap();
        let brain = Brain::open(BrainConfig {
            data_dir: dir.path().to_owned(),
            ontology_path: "tests/fixtures/brain_ontology.toml".into(),
            ..config
        });
        (dir, brain.unwrap())
    }

    /// How often `write` gives way to questions.
    fn count<T>(brain: &Brain, write: impl FnOnce() -> Result<T, Error>) -> usize {
        let before = brain.again.asking().gave_way;
        write().unwrap();
        brain.again.asking().gave_way - before
    }

    #[test]
    fn a_write_waits_for_earlier_questions_only() {
        let again = Again::default();
        again.give_way();
        let first = again.ask();
        // The question itself may write, at once.
        let start = Instant::now();
        again.give_way();
        assert!(start.elapsed() < PATIENCE / 4);
        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            let write = s.spawn(|| {
                again.give_way();
                done.store(true, SeqCst);
            });
            std::thread::sleep(Duration::from_millis(50));
            assert!(!done.load(SeqCst), "a write went ahead");
            let _later = again.ask();
            drop(first);
            write.join().unwrap();
            // The later question is still open and did not hold it up.
            assert!(start.elapsed() < PATIENCE / 2);
        });
        assert!(done.load(SeqCst));
    }

    /// Two threads that answer questions and write meanwhile must not wait
    /// for each other.
    #[test]
    fn a_thread_with_a_question_waits_for_no_other() {
        let again = Again::default();
        let _mine = again.ask();
        let (asked, done) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));
        std::thread::scope(|s| {
            s.spawn(|| {
                let _theirs = again.ask();
                asked.wait();
                done.wait();
            });
            asked.wait();
            let start = Instant::now();
            again.give_way();
            let waited = start.elapsed();
            done.wait();
            assert!(waited < PATIENCE / 4, "{waited:?}");
        });
    }

    /// A long import must let a question in between two of its notes, and
    /// a note that arrives from another brain is a write like any other.
    #[test]
    fn every_note_of_a_batch_gives_way() {
        use crate::activity::{ActivityEpisode, ExcludeBundlesPolicy};
        let excluded_bundles = ["org.example.vault".to_string()].into();
        let (_dir, brain) = brain(BrainConfig {
            redaction_policy: Some(Box::new(ExcludeBundlesPolicy { excluded_bundles })),
            ..Default::default()
        });
        let at = chrono::Utc::now();
        let episode = |n: usize| ActivityEpisode {
            id: format!("episode-{n}"),
            started_at: at,
            ended_at: at,
            bundle_id: "org.example.editor".into(),
            app_name: "Editor".into(),
            window_title: Some(format!("Harbor ledger, page {n}")),
            url: None,
            excerpt: Some(format!("The harbor export stalled on page {n}")),
            source: "test".into(),
            source_event_count: 1,
            metadata: Default::default(),
            wing: None,
        };
        let mut episodes: Vec<_> = (0..5).map(episode).collect();
        // What is not kept is not written.
        for (rejected, kept) in [(5, 0), (1, 4)] {
            for (n, episode) in episodes.iter_mut().enumerate() {
                let app = ["editor", "vault"][usize::from(n < rejected)];
                episode.bundle_id = format!("org.example.{app}");
            }
            let import = || {
                let stats = brain.ingest_activity(&episodes)?;
                assert_eq!(stats.episodes_inserted, kept);
                Ok(())
            };
            assert_eq!(count(&brain, import), kept);
        }
        for key in ["filed-1", "filed-2"] {
            let opts = RememberOpts {
                wing: Some("retired".into()),
                ..Default::default()
            };
            brain.remember_with(key, "A harbor note", opts).unwrap();
        }
        let refile = |apply, changes| {
            let report = brain.reclassify_wings_in(&["retired"], apply)?;
            assert_eq!(report.changed(), changes);
            Ok(())
        };
        assert_eq!(count(&brain, || refile(false, 2)), 0);
        assert_eq!(count(&brain, || refile(true, 2)), 2);
        // Nothing is left to refile.
        assert_eq!(count(&brain, || refile(true, 0)), 0);
        let retract = || Ok(brain.tombstone_shared("wing", "0000").is_ok());
        assert_eq!(count(&brain, retract), 1);
        let pack = spectral_ingest::federation_sync::Pack {
            wing_id: "wing".into(),
            objects: Vec::new(),
            tombstones: Vec::new(),
        };
        let import = || Ok(brain.import_shared_wing(&pack).is_ok());
        assert_eq!(count(&brain, import), 1);
    }

    /// Finds a triple in each line of a text.
    struct Reader;

    impl spectral_tact::LlmClient for Reader {
        fn complete(
            &self,
            prompt: &str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send + '_>>
        {
            let triples: Vec<_> = ["Library", "Final Exam"]
                .iter()
                .filter(|topic| prompt.contains(&format!("Mark studies for the {topic}.")))
                .map(|topic| {
                    format!(
                        r#"{{"subject": "Mark", "predicate": "studies", "object": "{topic}", "confidence": 0.9}}"#
                    )
                })
                .collect();
            let found = format!(r#"{{"triples": [{}]}}"#, triples.join(", "));
            Box::pin(async move { Ok(found) })
        }
    }

    /// A call of several steps gives way once, not before each step.
    #[test]
    fn every_call_gives_way_once() {
        let (_dir, brain) = brain(BrainConfig {
            llm_client: Some(Box::new(Reader)),
            enable_spectrogram: true,
            ..Default::default()
        });
        let brain = &brain;
        let once = |what: &str, times: usize| assert_eq!(times, 1, "{what}");
        let note = |key: &str| brain.remember(key, &format!("Mark reads {key}"), Private);
        let id = note("a").unwrap().memory_id;
        note("b").unwrap();
        let sources = ["a".to_string(), "b".to_string()];
        let (mark, exam) = (("person", "Mark"), ("topic", "Final Exam"));

        once("remember", count(brain, || note("c")));
        let with = || brain.consolidate_with(&sources, "with", HourlyRollup, |t| t.join(" "));
        once("consolidate_with", count(brain, with));
        let extractive = || brain.consolidate_extractive(&sources, "longest", HourlyRollup);
        once("consolidate_extractive", count(brain, extractive));
        let given = || brain.consolidate_as(&sources, "given", HourlyRollup, "Mark reads");
        once("consolidate_as", count(brain, given));
        let into = || brain.consolidate_into(&sources, "with", &Default::default());
        once("consolidate_into", count(brain, into));

        let plain = || brain.assert("Mark", "studies", "Library", 0.9, Private);
        once("assert", count(brain, plain));
        let typed = || brain.assert_typed(mark, "studies", exam, 0.9, Private);
        once("assert_typed", count(brain, typed));
        let from = || brain.assert_typed_from(&id, mark, "studies", exam, 0.9, Private);
        once("assert_typed_from", count(brain, from));

        for (text, triples) in [
            ("Nothing of note.", 0),
            (
                "Mark studies for the Library.\nMark studies for the Final Exam.",
                2,
            ),
        ] {
            let read = || {
                let read = brain.ingest_text(text, IngestTextOpts::default())?;
                assert_eq!(read.triples_asserted, triples);
                Ok(())
            };
            once("ingest_text", count(brain, read));
        }

        once(
            "repair_derivations",
            count(brain, || brain.repair_derivations(99)),
        );
        #[allow(deprecated)]
        let profiles = || brain.backfill_spectrograms();
        once("backfill_spectrograms", count(brain, profiles));
        let now = RecognitionContext::empty().with_now(chrono::Utc::now());
        let landmarks = || brain.persist_landmark_constellations(Private, &now, 6, 10);
        once("persist_landmark_constellations", count(brain, landmarks));
        // With nothing to enrol again, there is no write.
        for pending in [0, 1] {
            if pending == 1 {
                let mut engine = brain.recognition.lock().unwrap();
                engine.store_mut().mark_pending(&id).unwrap();
            }
            let retry = || {
                assert_eq!(brain.drain_enrolment_retries(8), pending);
                Ok(())
            };
            assert_eq!(count(brain, retry), pending);
        }
    }

    /// A caller's own code runs in the middle of some calls. What it saves
    /// is a write of its own.
    #[test]
    fn a_save_from_a_callback_gives_way_too() {
        let (_dir, brain) = brain(BrainConfig::default());
        brain.remember("a", "The harbor export", Private).unwrap();
        let merge = || {
            brain.consolidate_with(&["a".to_string()], "merged", HourlyRollup, |texts| {
                brain.remember("aside", "A harbor note", Private).unwrap();
                texts.join(" ")
            })
        };
        assert_eq!(count(&brain, merge), 2);
    }

    #[test]
    fn a_write_does_not_wait_forever() {
        let again = Again::default();
        let _question = again.ask();
        std::thread::scope(|s| {
            s.spawn(|| {
                // The next write on the same thread waits anew.
                for _ in 0..2 {
                    let start = Instant::now();
                    again.give_way();
                    let waited = start.elapsed();
                    assert!(waited >= PATIENCE && waited < PATIENCE * 2, "{waited:?}");
                }
            });
        });
    }
}
