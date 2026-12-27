// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use ndms_transport::{ClickAccent, MeterMap};
use serde_json::json;

#[test]
fn click_pattern_is_saved_per_meter_region_and_keeps_sibling_fields() {
    let original = ProjectDocument::new();
    let mut manifest = original.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar":0,"numerator":7,"denominator":8,"clickCount":2,"clickAccents":6},
        {"bar":2,"numerator":7,"denominator":8,"gridCount":3,"gridAccents":4,"future":"keep"}
    ]);
    let document = original.with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(document.clone());
    let stamp = session.stamp();
    let change = Command::SetClickPattern {
        bar: 2,
        count: 32,
        accents: 2 << 62,
    };
    let changed = session.apply(stamp, &[change]).unwrap();
    assert_ne!(changed, stamp);
    let path = tempfile::tempdir().unwrap();
    let bundle = path.path().join("edited.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    let meters = MeterMap::from_manifest(reopened.manifest()).unwrap();
    assert_eq!(meters.at_bar(0).marker.click_accent(1), ClickAccent::Normal);
    let edited = meters.at_bar(2).marker;
    assert_eq!(edited.pulses_per_bar(), 32);
    assert_eq!(edited.click_accent(0), ClickAccent::Muted);
    assert_eq!(edited.click_accent(31), ClickAccent::Strong);
    assert_eq!((edited.grid_count, edited.grid_accents), (3, 4));
    assert_eq!(
        reopened.manifest()["transport"]["meterMarkers"][1]["future"],
        "keep"
    );
    session.undo(changed).unwrap();
    assert_eq!(session.document().manifest(), document.manifest());
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["transport"],
        reopened.manifest()["transport"]
    );
}

#[test]
fn click_pattern_creates_the_implicit_base_and_rejects_unknown_bars_or_invalid_levels() {
    let doc = ProjectDocument::new();
    let mut session = ProjectSession::new(doc.clone());
    let stamp = session.stamp();
    for change in [
        Command::SetClickPattern {
            bar: 6,
            count: 2,
            accents: 2,
        },
        Command::SetClickPattern {
            bar: 0,
            count: 2,
            accents: 3,
        },
        Command::SetClickPattern {
            bar: 0,
            count: 33,
            accents: 1,
        },
    ] {
        assert!(session.apply(stamp, &[change]).is_err());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), doc.manifest());
    }
    let change = |count, accents| Command::SetClickPattern {
        bar: 0,
        count,
        accents,
    };
    assert_eq!(session.apply(stamp, &[change(0, 0)]).unwrap(), stamp);
    let changed = session.apply(stamp, &[change(5, 2)]).unwrap();
    let meter = MeterMap::from_manifest(session.document().manifest())
        .unwrap()
        .at_bar(0)
        .marker;
    assert_eq!(
        (meter.numerator, meter.denominator, meter.click_count),
        (4, 4, 5)
    );
    session.apply(changed, &[change(0, 0)]).unwrap();
    let meter = MeterMap::from_manifest(session.document().manifest())
        .unwrap()
        .at_bar(0)
        .marker;
    assert_eq!(meter.pulses_per_bar(), 4);
    assert_eq!(meter.click_accent(1), ClickAccent::Normal);
}
