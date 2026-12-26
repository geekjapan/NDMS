// SPDX-License-Identifier: AGPL-3.0-only
// Reference token IDs and cosine targets from Nota's e5-tokenizer-goldens.json
// and e5-embedding-reference.json at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::AssetStatus;

#[test]
fn unigram_normalizes_segments_and_truncates() {
    let cancel = Cancellation::default();
    let bytes = r#"{"model":{"type":"Unigram","unk_id":3,"vocab":[
        ["<s>",0],["<pad>",0],["</s>",0],["<unk>",0],["▁",-1],
        ["▁a",-1],["a",-2],["b",-1],["▁ab",-5],["▁é",-1],["<mask>",0]
    ]}}"#;
    let tok = UnigramTokenizer::from_json(bytes.as_bytes(), &cancel).unwrap();
    assert_eq!(
        tok.encode("  ａb\t𝍞😀 e\u{301}\n", 256, &cancel).unwrap(),
        [0, 5, 7, 4, 3, 9, 4, 2]
    );
    assert_eq!(tok.encode("ab ab", 4, &cancel).unwrap(), [0, 5, 7, 2]);
    assert_eq!(tok.encode("<s>", 256, &cancel).unwrap(), [0, 4, 3, 2]);
    assert_eq!(tok.encode("\t\n", 256, &cancel).unwrap(), [0, 2]);
    cancel.cancel();
    assert!(matches!(
        tok.encode("ab", 256, &cancel),
        Err(AnalysisError::Cancelled)
    ));
}

#[test]
fn load_checks_cancellation_and_local_asset_pin() {
    let path = tempfile::tempdir().unwrap();
    let cancel = Cancellation::default();
    assert!(matches!(
        TextEmbedder::load(path.path(), path.path(), &cancel),
        Err(AnalysisError::Asset(AssetStatus::Missing))
    ));
    std::fs::write(path.path().join(E5_TOKENIZER.name), b"{}").unwrap();
    assert!(matches!(
        TextEmbedder::load(path.path(), path.path(), &cancel),
        Err(AnalysisError::Asset(AssetStatus::LengthMismatch { .. }))
    ));
    cancel.cancel();
    assert!(matches!(
        TextEmbedder::load(path.path(), path.path(), &cancel),
        Err(AnalysisError::Cancelled)
    ));
}

fn cosine(left: &[f32; DIM], right: &[f32; DIM]) -> f32 {
    left.iter().zip(right).map(|(l, r)| l * r).sum()
}

#[test]
#[ignore = "requires the pinned local ONNX Runtime and multilingual-e5-small assets"]
fn pinned_e5_matches_reference_and_ranks_multilingual_questions() {
    let directory = std::env::var_os("NDMS_E5_DIR").expect("set the approved E5 directory");
    let runtime = std::env::var_os("NDMS_ONNX_RUNTIME").expect("set the approved runtime path");
    let cancel = Cancellation::default();
    let mut model =
        TextEmbedder::load(Path::new(&runtime), Path::new(&directory), &cancel).unwrap();
    let queries = [
        "how do I duck the bass when the kick hits?",
        "как приглушить бас под бочку",
        "Comment exporter les pistes ?",
        "オーディオを書き出すには？",
    ];
    for (text, expected) in [
        (
            "query: how do I duck the bass when the kick hits?",
            &[
                0, 41, 1294, 12, 3642, 54, 87, 115, 2594, 70, 4950, 7, 3229, 70, 101630, 5962, 7,
                32, 2,
            ][..],
        ),
        (
            "query: как приглушить бас под бочку",
            &[
                0, 41, 1294, 12, 819, 440, 104617, 142206, 7769, 969, 3577, 23222, 2,
            ],
        ),
        (
            "Comment exporter les pistes ?",
            &[0, 16277, 31255, 56, 199, 47901, 7, 705, 2],
        ),
        ("emoji 🎹 piano", &[0, 28, 121505, 6, 3, 16569, 2]),
        (
            "  multiple   spaces\tand\nnewlines ",
            &[0, 48716, 32628, 7, 136, 3525, 59801, 6, 2],
        ),
    ] {
        assert_eq!(
            model.tokenizer.encode(text, 256, &cancel).unwrap(),
            expected
        );
    }
    let passages = [
        "Nota Compressor — Sidechain. Turn on Sidechain and pick the kick's track as the source.",
        "Export audio. Choose File, Export audio to render the arrangement to a WAV file.",
    ];
    let q = model.embed(&queries, true, &cancel).unwrap();
    let p = model.embed(&passages, false, &cancel).unwrap();
    let reference_query = model.embed(&queries[..1], true, &cancel).unwrap();
    let reference_passage = model.embed(&passages[..1], false, &cancel).unwrap();
    let reference_other = model.embed(&passages[1..], false, &cancel).unwrap();
    assert_eq!(q.len(), queries.len());
    assert_eq!(p.len(), passages.len());
    for vector in q.iter().chain(&p) {
        assert!((cosine(vector, vector) - 1.0).abs() < 1e-5);
    }
    let repeated = model
        .embed(&[queries[0]; MAX_BATCH], true, &cancel)
        .unwrap();
    assert_eq!(repeated.len(), MAX_BATCH);
    for vector in repeated {
        assert!(cosine(&vector, &reference_query[0]) > 0.999);
    }
    let reference = [
        0.02132338,
        -0.039468307,
        -0.041827574,
        -0.048449975,
        0.046513185,
        -0.035072275,
        0.000046500096,
        0.016832037,
    ];
    for (actual, expected) in reference_query[0].iter().zip(reference) {
        assert!((actual - expected).abs() < 2e-3);
    }
    assert!((cosine(&reference_query[0], &reference_passage[0]) - 0.8528795).abs() < 2e-3);
    assert!((cosine(&reference_query[0], &reference_other[0]) - 0.799910).abs() < 2e-3);
    for (question, expected) in q.iter().zip([0, 0, 1, 1]) {
        let relevant = cosine(question, &p[expected]);
        let other = cosine(question, &p[1 - expected]);
        eprintln!("relevant cosine {relevant:.6}, distractor {other:.6}");
        assert!(relevant > other, "{relevant} <= {other}");
    }
    assert!(model.embed(&[], false, &cancel).unwrap().is_empty());
    assert!(matches!(
        model.embed(&[""; MAX_BATCH + 1], false, &cancel),
        Err(AnalysisError::TooLarge)
    ));
    let oversized = "a".repeat(MAX_TEXT_BYTES + 1);
    assert!(matches!(
        model.embed(&[&oversized], false, &cancel),
        Err(AnalysisError::TooLarge)
    ));
    cancel.cancel();
    assert!(matches!(
        model.embed(&queries, true, &cancel),
        Err(AnalysisError::Cancelled)
    ));
}
