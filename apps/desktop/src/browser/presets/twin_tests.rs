// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_project::ProjectDocument;
use ndms_session::twin::{TwinEdit, TwinStep};
use serde_json::json;

fn session() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":18}}]
            }))
            .unwrap(),
    )
}

#[test]
fn twin_browser_saves_reopens_and_restores_the_entire_user_bank() {
    let mut source = session();
    let track = source.track_id(0).unwrap();
    let view = ndms_instruments::twin_authoring::twin_parameter_index("view").unwrap();
    source
        .apply(
            source.stamp(),
            &[
                Command::EditTwin {
                    track,
                    edit: TwinEdit::ReplacePattern {
                        pattern: 7,
                        steps: vec![TwinStep {
                            notes: vec![1],
                            velocity: 12,
                            gate: 20,
                        }],
                        play: true,
                    },
                },
                Command::SetDeviceParameter {
                    device: source.device_id(track, DeviceKind::Instrument, 0).unwrap(),
                    index: view,
                    value: 1.,
                },
            ],
        )
        .unwrap();
    let preset = devices(&source, track)[0]
        .capture(&source, "Synthetic Twin".into())
        .unwrap();
    assert_eq!(preset.params[view], 0.);
    assert!(preset.mcp_publication().is_none());
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let mut prefs = Preferences::load(&path).unwrap();
    prefs.presets.push(preset);
    prefs.save(&path).unwrap();
    let browser = super::super::BrowserState {
        preferences: Preferences::load(&path).unwrap(),
        ..Default::default()
    };
    let preset = &browser.preferences.presets[0];
    let patch = preset.palette_patch().unwrap();
    assert_eq!(
        browser.twin_part_presets(),
        vec![("Synthetic Twin".to_owned(), patch.clone())]
    );
    let mut dest = session();
    let track = dest.track_id(0).unwrap();
    let before = dest.twin_pattern(track, 7).unwrap();
    let commands = devices(&dest, track)[0].commands(preset).unwrap();
    assert_eq!(commands.len(), 1);
    dest.apply(dest.stamp(), &commands).unwrap();
    assert_eq!(dest.twin_parameters(track).unwrap()[view], 0.);
    let after = source.twin_pattern(source.track_id(0).unwrap(), 7).unwrap();
    assert_eq!(dest.twin_pattern(track, 7).unwrap(), after);
    dest.undo(dest.stamp()).unwrap();
    assert_eq!(dest.twin_pattern(track, 7).unwrap(), before);
    dest.redo(dest.stamp()).unwrap();
    assert_eq!(dest.twin_pattern(track, 7).unwrap(), after);
    dest.apply(
        dest.stamp(),
        &[Command::ApplyDevicePreset {
            target: PresetTarget::NewTrack,
            patch,
            tag: None,
        }],
    )
    .unwrap();
    assert_eq!(
        dest.twin_pattern(dest.track_id(1).unwrap(), 7).unwrap(),
        after
    );
    let mut invalid = serde_json::to_value(preset).unwrap();
    invalid["twin"] = json!("short");
    assert!(serde_json::from_value::<Preset>(invalid.clone()).is_err());
    invalid["twin"] = json!(STANDARD.encode(vec![0; PresetPatterns::SIZE]));
    assert!(serde_json::from_value::<Preset>(invalid).is_err());
}
