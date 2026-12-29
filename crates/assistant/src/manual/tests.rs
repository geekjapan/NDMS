// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Instant;

use super::*;

const BASE: &str = "https://nota-daw.github.io/nota-docs/";

#[test]
fn bundled_word_search_matches_pinned_nota_top_three() {
    let cancel = Cancellation::default();
    let start = Instant::now();
    let probes = [
        (
            "how do I set up a sidechain on the compressor",
            "en",
            "en",
            "devices/audio-effects/compressor",
        ),
        (
            "sidechian compressor",
            "en",
            "en",
            "devices/audio-effects/compressor",
        ),
        ("how do I export stems", "en", "en", "export/export-audio"),
        ("command palette", "en", "en", "basics/command-palette"),
        ("сщььфтв зфдуееу", "en", "en", "basics/command-palette"),
        (
            "как открыть палитру команд",
            "en",
            "ru",
            "basics/command-palette",
        ),
        ("метроном", "ru", "ru", "basics/transport"),
        ("how to loop", "ru-RU", "en", "basics/transport"),
    ];
    let sections = SECTIONS.get_or_init(load_sections);
    assert_eq!(sections.len(), 1910);
    let index = INDEX.get_or_init(|| build_index(sections));
    let index_time = start.elapsed();
    for (query, ui, language, page) in probes {
        let (lang, ranked) = index.words(query, ui, &cancel).unwrap().unwrap();
        assert_eq!(lang, language, "{query}");
        if query != "how to loop" {
            let found = ranked
                .iter()
                .take(3)
                .any(|hit| sections[hit.ordinal].page == page && hit.coverage >= MIN_COVERAGE);
            assert!(
                found,
                "{query}: {:?}",
                ranked
                    .iter()
                    .take(3)
                    .map(|hit| (&sections[hit.ordinal].id, hit.coverage))
                    .collect::<Vec<_>>()
            );
        }
    }
    let start = Instant::now();
    let cold = search_manual("command palette", 3, &cancel).unwrap();
    let warm = search_manual("command palette", 3, &cancel).unwrap();
    assert_eq!(cold, warm);
    assert_eq!(cold[0].source, format!("{BASE}basics/command-palette/"));
    eprintln!(
        "Loaded and indexed {} bundled sections in {index_time:?}; two public warm queries in {:?}",
        sections.len(),
        start.elapsed()
    );

    let auto = search_manual("découper réorganiser", 3, &cancel).unwrap();
    assert!(
        auto.iter()
            .any(|hit| hit.source.contains("/fr/devices/instruments/sampler/"))
    );
    let french = search_manual_in_language("comment exporter", "fR_CA", 3, &cancel).unwrap();
    assert!(!french.is_empty());
    assert!(
        french
            .iter()
            .all(|hit| hit.source.starts_with(&format!("{BASE}fr/")))
    );

    let russian = search_manual("метроном", 3, &cancel).unwrap();
    assert_eq!(
        russian[0].source,
        format!(
            "{BASE}ru/basics/transport/#%D0%BC%D0%B5%D1%82%D1%80%D0%BE%D0%BD%D0%BE%D0%BC-%D0%B8-%D0%BF%D1%80%D0%B5%D0%B4%D0%BE%D1%82%D1%81%D1%87%D1%91%D1%82"
        )
    );
    assert!(
        search_manual("qwzx florbidity zamboni", 10, &cancel)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn passage_rows_and_semantic_fusion_use_the_bundled_order_and_chosen_language() {
    let passages = manual_passages();
    assert_eq!(passages.len(), 1910);
    assert!(passages[0].starts_with("Nota Docs. - [Start here]"));
    assert!(passages[727].starts_with("Documentation de Nota. - [Pour commencer]"));
    assert!(passages[1183].starts_with("Документация Nota. - [Начало работы]"));
    assert!(passages[1909].starts_with("Session — Сетка. У столбцов"));

    let mut sections = vec![[0.0; 384]; passages.len()];
    let mut question = [0.0; 384];
    question[0] = 1.0;
    sections[0][0] = 0.97;
    sections[29][0] = 0.95;
    sections[1183][0] = 1.0;
    let cancel = Cancellation::default();
    let hits =
        search_manual_with_vectors("command palette", 3, &cancel, &question, &sections).unwrap();
    assert_eq!(hits[0].source, format!("{BASE}basics/command-palette/"));
    assert_eq!(hits[1].source, BASE);
    assert!(
        !hits
            .iter()
            .any(|hit| hit.source.starts_with(&format!("{BASE}ru/")))
    );
    let local =
        search_manual_with_vectors("MIDI ピアノロール", 3, &cancel, &question, &sections).unwrap();
    assert_eq!(local[0].title, "Piano Roll");
    let russian = search_manual_with_vectors("жжжжж", 3, &cancel, &question, &sections).unwrap();
    assert_eq!(russian[0].source, format!("{BASE}ru/"));

    sections[727][0] = 0.95;
    for (query, ui, folder) in [
        ("qwzx florbidity zamboni", "fr_CA", "fr/"),
        ("qwzx florbidity zamboni", "ja", ""),
        ("жжжжж", "fr", "ru/"),
    ] {
        let hits =
            search_manual_with_vectors_in_language(query, ui, 3, &cancel, &question, &sections)
                .unwrap();
        assert_eq!(hits[0].source, format!("{BASE}{folder}"));
        assert_eq!(
            manual_topic(&manual_home(query, ui)).unwrap().hit.source,
            hits[0].source
        );
    }

    sections[0][0] = 0.82;
    sections[29][0] = 0.0;
    sections[1183][0] = 0.0;
    assert!(
        search_manual_with_vectors("qwzx florbidity zamboni", 3, &cancel, &question, &sections)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn vector_search_rejects_invalid_shapes_and_nonfinite_values() {
    let cancel = Cancellation::default();
    let mut question = [0.0; 384];
    let mut rows = vec![[0.0; 384]; 1910];
    assert!(matches!(
        search_manual_with_vectors("warp", 3, &cancel, &question, &rows[..1909]),
        Err(AssistantError::InvalidModelResponse)
    ));
    question[0] = f32::NAN;
    assert!(matches!(
        search_manual_with_vectors("warp", 3, &cancel, &question, &rows),
        Err(AssistantError::InvalidModelResponse)
    ));
    question[0] = 0.0;
    rows[1909][383] = f32::INFINITY;
    assert!(matches!(
        search_manual_with_vectors("warp", 3, &cancel, &question, &rows),
        Err(AssistantError::InvalidModelResponse)
    ));
    assert!(matches!(
        search_manual_with_vectors("  ", 3, &cancel, &question, &rows),
        Err(AssistantError::Empty)
    ));
    cancel.cancel();
    assert!(matches!(
        search_manual_with_vectors("warp", 3, &cancel, &question, &rows),
        Err(AssistantError::Cancelled)
    ));
}

#[test]
fn query_prefix_preserves_short_inputs_and_fits_the_search_limits() {
    let cancel = Cancellation::default();
    for input in ["  ", "\tExport WAV 😊 \n", "ワープの設定", "😊🎛️ warp"] {
        assert_eq!(manual_query_prefix(input), input);
    }
    let japanese = "ワープの設定".repeat(90);
    let prefix = manual_query_prefix(&japanese);
    assert_eq!(prefix.len(), 510);
    assert!(japanese.starts_with(prefix));
    assert_eq!(
        search_manual(prefix, 1, &cancel).unwrap()[0].title,
        "Warp and time-stretch"
    );
    let words = (0..40).map(|n| format!("term{n} ")).collect::<String>();
    let prefix = manual_query_prefix(&words);
    assert_eq!(prefix.split_whitespace().count(), 32);
    assert!(words.starts_with(prefix));
    assert!(matches!(
        search_manual(&words, 1, &cancel),
        Err(AssistantError::Limit(_))
    ));
    assert!(search_manual(prefix, 1, &cancel).is_ok());
    let emoji = format!("{}😊", "a".repeat(511));
    assert_eq!(manual_query_prefix(&emoji).len(), 511);
    assert_eq!(manual_query_prefix(&" ".repeat(520)).len(), 512);
}
