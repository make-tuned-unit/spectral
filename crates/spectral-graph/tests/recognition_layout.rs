//! A `recognition.db` written before integer memory keys keeps working until
//! a vacuum converts it. Read-only opens of either layout serve the same
//! verdicts and never convert.

use std::path::PathBuf;

use rusqlite::{Connection, OpenFlags};
use spectral_core::visibility::Visibility;
use spectral_graph::brain::{Brain, BrainConfig, EntityPolicy};
use spectral_graph::Error;
use spectral_recognition::SqliteRecognitionStore;
use tempfile::TempDir;

const NOTES: [(&str, &str); 3] = [
    (
        "ferry",
        "the ferry to rottnest island leaves fremantle at nine on saturdays",
    ),
    (
        "quokka",
        "the quokka photo from rottnest island reached the family archive",
    ),
    (
        "shed",
        "the garden shed roof needs new flashing before the winter storms",
    ),
];
const CUES: [&str; 4] = [
    "the ferry to rottnest island leaves fremantle at nine on saturdays",
    "the quokka photo from rottnest island",
    "garden shed roof flashing",
    "an unrelated sentence about tax returns and invoices",
];

fn open(tmp: &TempDir, read_only: bool) -> Brain {
    Brain::open(BrainConfig {
        data_dir: tmp.path().to_path_buf(),
        ontology_path: PathBuf::from("tests/fixtures/brain_ontology.toml"),
        entity_policy: EntityPolicy::Strict,
        activity_wing: "activity".into(),
        read_only,
        ..Default::default()
    })
    .unwrap()
}

fn keyed(tmp: &TempDir) -> bool {
    Connection::open_with_flags(
        tmp.path().join("recognition.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('recognition_pairs')
                       WHERE name = 'memory_key')",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn verdicts(brain: &Brain) -> Vec<String> {
    CUES.iter()
        .map(|cue| format!("{:?}", brain.recognize(cue).unwrap()))
        .collect()
}

#[test]
fn both_layouts_serve_the_same_verdicts_and_only_a_vacuum_converts() {
    let mut served = Vec::new();
    for text_layout in [true, false] {
        let tmp = TempDir::new().unwrap();
        if text_layout {
            SqliteRecognitionStore::create_text_layout(&tmp.path().join("recognition.db")).unwrap();
        }
        let brain = open(&tmp, false);
        for (key, text) in NOTES {
            brain.remember(key, text, Visibility::Private).unwrap();
        }
        let written = verdicts(&brain);
        drop(brain);
        assert_eq!(keyed(&tmp), !text_layout);

        let read_only = open(&tmp, true);
        assert_eq!(verdicts(&read_only), written);
        assert!(matches!(read_only.vacuum(), Err(Error::ReadOnly(_))));
        drop(read_only);
        assert_eq!(keyed(&tmp), !text_layout, "a read-only open never converts");

        let brain = open(&tmp, false);
        assert_eq!(
            keyed(&tmp),
            !text_layout,
            "a writable open does not convert"
        );
        brain.vacuum().unwrap();
        assert!(keyed(&tmp), "a vacuum leaves the file keyed");
        assert_eq!(verdicts(&brain), written);
        drop(brain);

        assert_eq!(verdicts(&open(&tmp, true)), written);
        served.push(written);
    }
    assert_eq!(served[0], served[1], "the layouts disagree");
    assert!(
        served[0][0].contains("Recognized"),
        "the first cue repeats a note word for word: {}",
        served[0][0]
    );
}
