//! A note that a request may not see changes nothing in its answer.
use chrono::{DateTime, Duration, Utc};
use spectral::{
    Brain, ConversationIndex, DocumentIndex, EvidenceTurn, HarmonyConfig,
    MemoryOutcome::{Used, Wrong},
    RecognitionContext, RememberOpts, TurnPlan, TurnPolicyVersion as Policy, TurnRequest,
    Visibility::{self, Private, Public, Team},
};

type Build = for<'a> fn(TurnPlan<'a>, &'a DocumentIndex, &'a ConversationIndex) -> TurnPlan<'a>;

/// Every kind of turn: a name, how many observations it takes, its policy
/// and its engines.
fn kinds() -> Vec<(&'static str, usize, Policy, Build)> {
    vec![
        ("default", 0, Policy::V1, |p, _, _| p),
        ("shaped", 0, Policy::V2Shaped, |p, _, _| p),
        ("recognition", 3, Policy::V1, |p, _, _| p),
        ("history", 3, Policy::V1, |p, _, _| p.with_history()),
        ("patterns", 3, Policy::V1, |p, _, _| {
            p.with_pattern_history()
        }),
        ("graph", 0, Policy::V1, |p, _, _| p.with_graph()),
        ("dialogue", 0, Policy::V1, |p, _, _| {
            p.with_dialogue(8, 6000)
        }),
        ("analogies", 1, Policy::V1, |p, _, _| {
            p.with_structural_analogies(3)
        }),
        ("conflicts", 0, Policy::V1, |p, _, _| {
            p.with_conflict_check()
        }),
        ("outcomes", 3, Policy::V1, |p, _, _| {
            p.with_history().with_ledger_outcomes()
        }),
        ("conversations 1", 0, Policy::ConversationsV1, |p, _, _| p),
        ("conversations 2", 0, Policy::ConversationsV2, |p, _, _| p),
        (
            "dated conversations",
            0,
            Policy::ConversationsDatesV2,
            |p, _, _| p,
        ),
        ("own conversation index", 0, Policy::V1, |p, _, c| {
            p.with_conversations(c, 10, 4000)
        }),
        ("harmony", 0, Policy::V1, |p, _, _| {
            p.with_harmony_kept(HarmonyConfig::full(), 10, 4000)
        }),
        ("harmony, own index", 0, Policy::V1, |p, _, c| {
            p.with_harmony(c, HarmonyConfig::full(), 10, 4000)
        }),
        ("situated harmony", 3, Policy::V1, |p, _, _| {
            p.with_situated_harmony(None, HarmonyConfig::full(), 10, 4000)
                .with_graph()
                .with_dialogue(8, 6000)
                .with_structural_analogies(3)
                .with_conflict_check()
                .with_ledger_outcomes()
        }),
        ("documents", 0, Policy::V1, |p, d, _| {
            p.with_routed_documents(d, 8)
        }),
        ("responses", 0, Policy::V1, |p, d, _| p.with_responses(d, 8)),
        ("recurring cues", 3, Policy::V1, |p, d, _| {
            p.with_recurring_cues(d, 8).with_history()
        }),
    ]
}

/// Everything a turn says, field by field, without what is new each time.
fn facts(e: &EvidenceTurn) -> Vec<(&'static str, String)> {
    vec![
        ("hits", format!("{:?}", e.turn.hits)),
        ("recognition", format!("{:?}", e.turn.recognition)),
        ("sequence", format!("{:?}", e.turn.sequence)),
        ("completion", format!("{:?}", e.turn.completion)),
        ("connections", format!("{:?}", e.turn.connections)),
        ("used together", format!("{:?}", e.turn.used_together)),
        ("ranks", format!("{:?}", e.ranks)),
        ("conversation", format!("{:?}", e.conversation)),
        ("harmony", format!("{:?}", e.harmony)),
        ("telemetry", format!("{:?}", e.harmony_telemetry)),
        ("prior outcomes", format!("{:?}", e.prior_outcomes)),
        ("similar outcomes", format!("{:?}", e.similar_outcomes)),
        ("graph", format!("{:?}", e.graph)),
        ("dialogue", format!("{:?}", e.dialogue)),
        ("conflicts", format!("{:?}", e.hit_conflicts)),
        ("adjustments", format!("{:?}", e.outcome_adjustments)),
        ("analogies", format!("{:?}", e.analogies)),
        ("episodes", format!("{:?}", e.episodes())),
        ("pattern episodes", format!("{:?}", e.pattern_episodes())),
    ]
}

/// A small reproducible source of chance.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % sides
    }
    fn text(&mut self) -> String {
        const WORDS: &str = "harbor lantern copper engine valve orchard signal ferry ledger \
            canvas winter turbine archive kettle meadow socket timber anchor beacon quarry \
            deploy failed because changed instead decided visited painted walked bought \
            total average reactor pump pressure alarm report message window garden";
        let words: Vec<_> = WORDS.split_whitespace().collect();
        let mut text: Vec<_> = (0..6 + self.roll(9))
            .map(|_| words[self.roll(words.len())])
            .collect();
        if self.roll(3) == 0 {
            text.insert(0, ["Ana:", "Ben:", "user:", "assistant:"][self.roll(4)]);
        }
        text.join(" ")
    }
    fn audience(&mut self) -> Visibility {
        [Private, Team, Public][self.roll(3)]
    }
}

const STEPS: [&str; 4] = [
    "pump pressure alarm in reactor three",
    "valve changed because the turbine failed",
    "engine report says copper signal lost",
    "decided to visit the harbor instead",
];

struct World {
    brain: Brain,
    _dir: tempfile::TempDir,
    dice: Dice,
    texts: Vec<String>,
    now: DateTime<Utc>,
}

impl World {
    fn new(seed: u64) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let now = Utc::now() + Duration::days(1);
        let mut w = Self {
            brain: Brain::open(dir.path())?,
            _dir: dir,
            dice: Dice(seed),
            texts: Vec::new(),
            now,
        };
        let start = now - Duration::days(300);
        for session in 0..28 {
            let audience = w.dice.audience();
            for step in 0..4 + w.dice.roll(4) {
                // Some sessions repeat the same known steps.
                let text = match (session % 4, STEPS.get(step)) {
                    (0, Some(known)) => (*known).to_owned(),
                    _ => w.dice.text(),
                };
                let at = start + Duration::minutes((session * 1440 + step * 3) as i64);
                w.save(
                    &format!("n{session}-{step}"),
                    &text,
                    audience,
                    &format!("s{session}"),
                    at,
                )?;
                w.texts.push(text);
            }
        }
        // Earlier sessions reported what helped and what was wrong.
        for i in 0..6 {
            let query = w.texts[i * 17 % w.texts.len()].clone();
            let request = TurnRequest::query(&query, Private)
                .with_observations(&STEPS[..3])
                .with_context(RecognitionContext::empty().with_session(format!("p{i}")));
            let turn = w.brain.turn_in_situation(&request)?;
            let reports: Vec<_> = turn
                .hits
                .iter()
                .take(3)
                .enumerate()
                .map(|(at, h)| (h.key.as_str(), if (at + i) % 3 == 0 { Wrong } else { Used }))
                .collect();
            w.brain.record_turn_outcome(&turn.receipt, &reports)?;
        }
        Ok(w)
    }

    fn save(
        &self,
        key: &str,
        text: &str,
        audience: Visibility,
        session: &str,
        at: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        self.brain.remember_with(
            key,
            text,
            RememberOpts {
                visibility: audience,
                created_at: Some(at),
                session_id: Some(session.to_owned()),
                episode_id: Some(session.to_owned()),
                ..Default::default()
            },
        )?;
        Ok(())
    }

    /// Ask every kind of turn for two audiences, inside a session with
    /// notes of its own and outside.
    fn ask(&self) -> anyhow::Result<Vec<(String, &'static str, String)>> {
        let mut all = Vec::new();
        for audience in [Private, Public] {
            let context = RecognitionContext::empty().with_now(self.now);
            let documents = self.brain.document_index(audience)?;
            let conversations = self.brain.conversation_index(audience, &context)?;
            for (name, seen, policy, build) in kinds() {
                for (i, session) in ["fresh", "s3", "s8"].iter().enumerate() {
                    let query = &self.texts[(i * 31 + 5) % self.texts.len()];
                    let mut request = TurnRequest::query(query, audience)
                        .with_observations(&STEPS[..seen])
                        .with_context(context.clone().with_session(*session));
                    request.policy = policy;
                    let turn = build(
                        self.brain.prepare_turn(&request),
                        &documents,
                        &conversations,
                    )
                    .deliver()?;
                    all.extend(facts(&turn).into_iter().map(|(field, said)| {
                        (format!("{name} for {audience:?} in {session}"), field, said)
                    }));
                }
            }
        }
        Ok(all)
    }
}

/// Names each kind of turn and field that differs, once.
fn differences(
    before: &[(String, &'static str, String)],
    after: &[(String, &'static str, String)],
) -> Vec<String> {
    assert_eq!(before.len(), after.len());
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| a != b)
        .map(|((turn, field, was), (_, _, is))| {
            let at = was
                .bytes()
                .zip(is.bytes())
                .position(|(a, b)| a != b)
                .unwrap_or(was.len().min(is.len()));
            let near = |s: &str| {
                s.chars()
                    .skip(at.saturating_sub(60))
                    .take(160)
                    .collect::<String>()
            };
            format!(
                "{turn}: {field}\n    was: {}\n    is:  {}",
                near(was),
                near(is)
            )
        })
        .collect()
}

#[test]
fn a_later_note_changes_no_earlier_answer() -> anyhow::Result<()> {
    let mut found = Vec::new();
    for seed in [11, 12, 13] {
        let mut w = World::new(seed)?;
        w.ask()?;
        let before = w.ask()?;
        assert_eq!(
            differences(&before, &w.ask()?),
            Vec::<String>::new(),
            "asking again is stable"
        );
        for i in 0..12 {
            // Copies of the question, of the observations and of stored
            // notes, in the request's own session and in others.
            let text = match i % 4 {
                0 => w.texts[(i * 31 + 5) % w.texts.len()].clone(),
                1 => STEPS[i % 3].to_owned(),
                _ => w.dice.text(),
            };
            let audience = w.dice.audience();
            let session = ["s3", "s8", "fresh", "s0", "later"][i % 5];
            let at = w.now + Duration::nanoseconds(1) + Duration::minutes(i as i64);
            w.save(&format!("later-{i}"), &text, audience, session, at)?;
        }
        found.extend(differences(&before, &w.ask()?));
    }
    assert!(
        found.is_empty(),
        "{} differences\n{}",
        found.len(),
        found.join("\n")
    );
    Ok(())
}

#[test]
fn a_private_note_changes_no_public_answer() -> anyhow::Result<()> {
    let mut found = Vec::new();
    for seed in [21, 22, 23] {
        let mut w = World::new(seed)?;
        w.ask()?;
        let public = |all: Vec<(String, &'static str, String)>| -> Vec<_> {
            all.into_iter()
                .filter(|(turn, _, _)| turn.contains("for Public"))
                .collect()
        };
        let before = public(w.ask()?);
        for i in 0..12 {
            let text = match i % 4 {
                0 => w.texts[(i * 31 + 5) % w.texts.len()].clone(),
                1 => STEPS[i % 3].to_owned(),
                _ => w.dice.text(),
            };
            let session = ["s3", "s8", "fresh", "s0", "hidden"][i % 5];
            let at = w.now - Duration::days(2) + Duration::minutes(i as i64);
            w.save(&format!("hidden-{i}"), &text, Private, session, at)?;
        }
        found.extend(differences(&before, &public(w.ask()?)));
    }
    assert!(
        found.is_empty(),
        "{} differences\n{}",
        found.len(),
        found.join("\n")
    );
    Ok(())
}
