// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use ndms_assistant::{Cancellation, search_manual};

#[test]
#[ignore = "run explicitly in release mode to measure the P27 offline search budget"]
fn offline_manual_search_p95() {
    const REPEATS: usize = 20;
    let queries = [
        (
            "arpeggiator",
            Some(("/nota-docs/devices/midi-effects/arp/", "Nota Arp")),
        ),
        (
            "découper réorganiser",
            Some(("/nota-docs/fr/devices/instruments/sampler/", "Découper")),
        ),
        (
            "инструменты правки",
            Some(("/nota-docs/ru/editing/piano-roll/", "Инструменты правки")),
        ),
        (
            "サイドチェインを設定する",
            Some(("/FEATURES.md#", "Sidechain routing")),
        ),
        ("qxzwunbound_982124", None),
    ];
    let cancel = Cancellation::default();
    let search = |(query, expected): (&str, Option<(&str, &str)>)| {
        let start = Instant::now();
        let hits = search_manual(query, 12, &cancel).unwrap();
        let elapsed = start.elapsed();
        if let Some((source, title)) = expected {
            assert!(
                hits.iter().any(|hit| hit.source.contains(source)
                    && hit.title.contains(title)
                    && !hit.excerpt.is_empty()),
                "missing manual section for {query:?}"
            );
        } else {
            assert!(hits.is_empty(), "unexpected matches for {query:?}");
        }
        elapsed
    };

    let cold = search(queries[0]);
    let mut samples = Vec::new();
    for _ in 0..REPEATS {
        samples.extend(queries.map(search));
    }
    samples.sort_unstable();
    let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
    println!(
        "offline manual, {} queries: cold={cold:?}, warm p50={:?}, p95={p95:?}, range={:?}..={:?}",
        samples.len(),
        samples[(samples.len() - 1) / 2],
        samples[0],
        samples.last().unwrap(),
    );
    assert!(
        p95 <= Duration::from_millis(300),
        "manual search p95 {p95:?}"
    );
}
