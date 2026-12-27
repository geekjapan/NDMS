// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use ndms_transport::MeterMap;
use serde_json::json;

#[test]
fn grid_accents_edit_only_the_selected_meter_region_and_support_undo() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4, "gridCount": 4, "gridAccents": 1},
        {"bar": 3, "numerator": 7, "denominator": 8, "clickCount": 3, "clickAccents": 6, "custom": true}
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest.clone()).unwrap());
    let stamp = session.stamp();
    for command in [
        Command::SetGridAccents {
            bar: 4,
            count: 5,
            accents: 0,
        },
        Command::SetGridAccents {
            bar: 3,
            count: 0,
            accents: 1,
        },
        Command::SetGridAccents {
            bar: 3,
            count: 3,
            accents: 8,
        },
        Command::SetGridAccents {
            bar: 3,
            count: 33,
            accents: 0,
        },
    ] {
        assert!(session.apply(stamp, &[command]).is_err());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &manifest);
    }
    let edit = [Command::SetGridAccents {
        bar: 3,
        count: 32,
        accents: 1 << 31,
    }];
    session.apply(stamp, &edit).unwrap();
    let mut expected = manifest.clone();
    expected["transport"]["meterMarkers"][1]["gridCount"] = json!(32);
    expected["transport"]["meterMarkers"][1]["gridAccents"] = json!(1_u32 << 31);
    assert_eq!(session.document().manifest(), &expected);
    let current = session.stamp();
    assert_eq!(session.apply(current, &edit).unwrap(), current);
    let meter = MeterMap::from_manifest(session.document().manifest()).unwrap();
    assert_eq!(
        meter.grid_lines(3).find(|line| line.accent).unwrap().beat,
        12.0 + 31.0 * 3.5 / 32.0
    );
    session.undo(current).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &expected);
}

#[test]
fn accenting_the_implicit_base_meter_keeps_an_older_projects_signature() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({"timeSigNumerator": 5, "timeSigDenominator": 8, "custom": true});
    let mut session = ProjectSession::new(doc.with_manifest(manifest.clone()).unwrap());
    let initial = session.document().manifest().clone();
    assert!(initial["transport"]["meterMarkers"].is_null());
    let stamp = session.stamp();
    session
        .apply(
            stamp,
            &[Command::SetGridAccents {
                bar: 0,
                count: 5,
                accents: 4,
            }],
        )
        .unwrap();
    let changed = session.document().manifest();
    let meter = MeterMap::from_manifest(changed).unwrap();
    assert_eq!(meter.at_bar(0).marker.numerator, 5);
    assert_eq!(meter.at_bar(0).marker.denominator, 8);
    assert_eq!(
        meter.grid_lines(0).find(|line| line.accent).unwrap().beat,
        1.0
    );
    assert_eq!(changed["transport"]["custom"], true);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &initial);
}
