//! Which scripts `recognize()` actually recognises — including unspaced CJK
//! scripts (Japanese and Chinese) via character-bigram tokenization.
//!
//! Space-separated scripts (Latin, Cyrillic, Arabic, Korean, Thai) take the
//! original whitespace-tokenized path bit-identically; unspaced CJK/Kana runs
//! emit overlapping 2-character tokens so short passages yield sufficient
//! landmarks, pairs, winnowed runs and shingles for verbatim and degraded
//! recognition.

use spectral_recognition::{RecognitionConfig, RecognitionEngine, SqliteRecognitionStore, Verdict};
use tempfile::TempDir;

/// Enrol `content`, then recognise the byte-identical string back.
fn verbatim_verdict(content: &str) -> Verdict {
    let dir = TempDir::new().unwrap();
    let store = SqliteRecognitionStore::open(&dir.path().join("r.db")).unwrap();
    let mut engine = RecognitionEngine::new(store, RecognitionConfig::default());
    engine.enroll("m1", content).unwrap();
    engine.recognize(content).unwrap().verdict
}

fn is_recognized(v: &Verdict) -> bool {
    matches!(v, Verdict::Recognized { .. })
}

/// Scripts that separate words with spaces all satisfy the verbatim claim,
/// including non-Latin ones.
#[test]
fn verbatim_recognition_holds_for_space_separated_scripts() {
    let cases: &[(&str, &str)] = &[
        (
            "english",
            "the deploy runbook lives in notion and covers rollback procedures for staging",
        ),
        (
            "russian",
            "руководство по развертыванию находится в notion и охватывает процедуры отката",
        ),
        (
            "arabic",
            "دليل النشر موجود في نوشن ويغطي إجراءات التراجع عن النشر للمرحلة التجريبية",
        ),
        (
            "korean",
            "배포 안내서는 노션에 있으며 스테이징 롤백 절차를 다룹니다 그리고 추가 설명이 있습니다",
        ),
        (
            "thai",
            "คู่มือการปรับใช้อยู่ในโนชันและครอบคลุมขั้นตอนการย้อนกลับสำหรับสเตจจิ้ง",
        ),
    ];
    for (name, text) in cases {
        assert!(
            is_recognized(&verbatim_verdict(text)),
            "{name}: byte-identical content was not Recognized"
        );
    }
}

/// Short unspaced Japanese and Chinese passages now recognize verbatim without
/// requiring artificial whitespace, while unrelated passages in the same
/// script stay `Novel`.
#[test]
fn short_unspaced_cjk_is_recognized_verbatim_and_rejects_unrelated() {
    let japanese = "デプロイ手順書はNotionにあり、ステージングのロールバック手順を網羅しています";
    let japanese_other = "明日のランチは渋谷の新しいラーメン屋で同僚と待ち合わせする予定です";
    let chinese = "部署手册在Notion中，涵盖了暂存环境的回滚流程和相关的操作说明";
    let chinese_other = "周末计划去郊外徒步旅行，顺便带上相机拍摄秋天的红叶风景";

    for (name, text, unrelated) in [
        ("japanese", japanese, japanese_other),
        ("chinese", chinese, chinese_other),
    ] {
        let dir = TempDir::new().unwrap();
        let store = SqliteRecognitionStore::open(&dir.path().join("r.db")).unwrap();
        let mut engine = RecognitionEngine::new(store, RecognitionConfig::default());
        engine.enroll("m1", text).unwrap();

        let exact = engine.recognize(text).unwrap();
        assert!(
            is_recognized(&exact.verdict),
            "{name} ({} chars) should be Recognized verbatim, got {:?}",
            text.chars().count(),
            exact.verdict
        );
        assert!(
            !exact.evidence.is_empty(),
            "{name}: recognized verdict must carry auditable evidence"
        );

        let novel = engine.recognize(unrelated).unwrap();
        assert_eq!(
            novel.verdict,
            Verdict::Novel,
            "{name}: unrelated passage in the same script should stay Novel"
        );
    }
}

/// Spaced and unspaced Japanese both satisfy verbatim recognition, and short
/// English continues to recognize identically.
#[test]
fn both_unspaced_and_spaced_japanese_and_short_english_recognize() {
    let english_short = "the deploy runbook lives in notion"; // 34 chars
    assert!(
        is_recognized(&verbatim_verdict(english_short)),
        "short English should be Recognized"
    );

    let japanese = "デプロイ手順書はNotionにあり、ステージングのロールバック手順を網羅しています";
    assert!(
        is_recognized(&verbatim_verdict(japanese)),
        "unspaced Japanese should be Recognized"
    );

    let japanese_spaced =
        "デプロイ 手順書 は Notion に あり ステージング の ロールバック 手順 を 網羅 し て い ます";
    assert!(
        is_recognized(&verbatim_verdict(japanese_spaced)),
        "spaced Japanese should also be Recognized"
    );
}

/// Longer CJK passages continue to recognize verbatim as well.
#[test]
fn longer_cjk_passages_are_recognized() {
    let japanese = "デプロイ手順書はNotionにあり、ステージングのロールバック手順を網羅しています";
    let chinese = "部署手册在Notion中，涵盖了暂存环境的回滚流程和相关的操作说明";

    for (name, text) in [("japanese", japanese), ("chinese", chinese)] {
        let doubled = text.repeat(2);
        assert!(
            is_recognized(&verbatim_verdict(&doubled)),
            "{name}: even at {} chars the passage is not Recognized",
            doubled.chars().count()
        );
    }
}
