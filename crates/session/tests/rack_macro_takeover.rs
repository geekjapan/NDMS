// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState};
use ndms_session::{Command, DeviceKind, ProjectSession, RackEdit};
use serde_json::{Value, json};

/// Macro 1 drives the level of the only chain, or its transposition in a MIDI rack.
fn project(kind: RackKind, saved: f32, lane: bool) -> ProjectDocument {
    let midi = kind == RackKind::Midi;
    let mut rack = RackState::empty(kind);
    rack.thru = false;
    rack.macro_values[0] = saved;
    let mut chain = Chain::default();
    if midi {
        chain.midi.push(Child {
            kind: 2,
            params: vec![0., 0., 0.],
            ..Child::default()
        });
    }
    if kind == RackKind::Instrument {
        chain.instrument.kind = 0;
    }
    rack.chains.push(chain);
    rack.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: if midi { -1000 } else { -2 },
        parameter: if midi { 2 } else { 0 },
        min: 0.,
        max: if midi { 24. } else { 1. },
        curve: 0,
    });
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut track = json!({"type":1,"instrument":{"kind":0},"midiClips":[{
        "startBeat":0,"lengthBeats":1,"notes":[
            {"pitch":57,"start":0,"length":1,"velocity":0.8}]}]});
    let mut curve = json!({"points":[{"beat":0,"value":0.1}]});
    match kind {
        RackKind::Midi => {
            track["midiEffects"] = json!([{"kind":6,"state":state}]);
            curve["target"] = json!(4);
            curve["deviceIndex"] = json!(0);
            curve["paramIndex"] = json!(0);
        }
        RackKind::Audio => {
            track["devices"] = json!([{"builtinKind":5,"state":state}]);
            curve["target"] = json!(3);
            curve["deviceIndex"] = json!(0);
            curve["pluginParamId"] = json!("macro1");
        }
        _ => {
            track["instrument"] = json!({"kind":3,"state":state});
            curve["target"] = json!(3);
            curve["deviceIndex"] = json!(-1);
            curve["pluginParamId"] = json!("macro1");
        }
    }
    track["automation"] = if lane { json!([curve]) } else { json!([]) };
    document
        .with_manifest(json!({"formatVersion":39,"tracks":[track]}))
        .unwrap()
}

fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut pcm = vec![[0.; 2]; 8192];
    assert!(ndms_engine::Renderer::render_audition(document, 48_000, &mut pcm, || false).unwrap());
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.001));
    pcm
}

fn curve(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["automation"][0]["points"]
}

/// Nota opens an automation write on the rack's own lane when a macro knob is grabbed
/// (RackCard.Macros.cs:78-88, IRackAccess.cs:142,391, RackCardView.cs:684).
#[test]
fn f1028_a_moved_rack_macro_takes_over_its_lane_until_it_is_resumed() {
    for (kind, device) in [
        (RackKind::Audio, DeviceKind::Audio),
        (RackKind::Instrument, DeviceKind::Instrument),
        (RackKind::Midi, DeviceKind::Midi),
    ] {
        let mut session = ProjectSession::new(project(kind, 0.9, true));
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, device, 0).unwrap();
        let before = curve(&session).clone();
        let automated = render(&session.playback_document().unwrap());
        let edit = |index, value, name| Command::EditRack {
            rack,
            edit: RackEdit::SetMacro { index, value, name },
        };
        // A new name or another macro leaves the curve in charge.
        for command in [edit(0, None, Some("Tone".into())), edit(1, Some(0.5), None)] {
            session.apply_manual(session.stamp(), &[command]).unwrap();
            assert!(!session.has_automation_overrides(), "{kind:?}");
        }
        session
            .apply_manual(session.stamp(), &[edit(0, Some(0.5), None)])
            .unwrap();
        assert_eq!(
            session
                .overridden_automation(Some(track))
                .collect::<Vec<_>>(),
            [0],
            "{kind:?}"
        );
        assert_eq!(curve(&session), &before);
        let manual = render(&session.playback_document().unwrap());
        assert!(manual != automated, "{kind:?}");
        assert!(manual == render(&project(kind, 0.5, false)), "{kind:?}");
        session.undo(session.stamp()).unwrap();
        assert!(session.has_automation_overrides(), "{kind:?}");
        session
            .reenable_automation(session.stamp(), Some(track), Some(0))
            .unwrap();
        assert!(!session.has_automation_overrides(), "{kind:?}");
        assert!(render(&session.playback_document().unwrap()) == automated);
    }
}
