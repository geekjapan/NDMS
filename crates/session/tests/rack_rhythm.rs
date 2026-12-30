// SPDX-License-Identifier: AGPL-3.0-only

//! A Rhythm in a rack chain is edited as the Rhythm of a track is.

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState, grouping::DRUM_BASE};
use ndms_session::{
    Command, DeviceKind, ProjectSession, RackEdit, RackRhythm, RhythmEdit, RhythmMacroDestination,
    RhythmStep,
};
use serde_json::json;

const RACKS: [(RackKind, Option<usize>); 3] = [
    (RackKind::Instrument, None),
    (RackKind::Drum, None),
    (RackKind::Drum, Some(1)),
];

fn rhythm() -> Chain {
    let mut chain = Chain {
        trigger: 36,
        instrument: Child {
            kind: 12,
            ..Child::default()
        },
        ..Chain::default()
    };
    chain.instrument.payload = Payload::Bytes(Vec::new());
    chain
}

/// The first track holds a rack whose second chain is a Rhythm. The second track is a Rhythm.
fn session(kind: RackKind, outer: Option<usize>) -> ProjectSession {
    let mut rack = RackState::empty(kind);
    rack.chains.extend([Chain::default(), rhythm()]);
    let root = if outer.is_some() {
        let mut root = RackState::empty(RackKind::Instrument);
        root.chains.extend([
            Chain::default(),
            Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(rack)),
                    ..Child::default()
                },
                ..Chain::default()
            },
        ]);
        root
    } else {
        rack
    };
    let device = if root.kind == RackKind::Drum { 4 } else { 3 };
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&root.encode().unwrap())
        .unwrap();
    let host = outer.map_or(-1, |outer| DRUM_BASE - outer as i32);
    let link = json!({
        "device": host, "targetKind": 1, "targetChain": 1, "param": 40, "source": 0, "base": 0.5
    });
    let doc = doc.with_manifest(json!({
        "formatVersion": 39,
        "transport": {"bpm": 120},
        "tracks": [
            {"type": 1, "instrument": {"kind": device, "state": state}, "cvLinks": [link],
             "midiClips": [{
                "startBeat": 0, "lengthBeats": 4, "active": true,
                "notes": [{"pitch": 36, "start": 0, "length": 1, "velocity": 0.8}]
             }]},
            {"type": 1, "instrument": {"kind": 12}},
        ],
    }));
    ProjectSession::new(doc.unwrap())
}

fn edit(
    session: &mut ProjectSession,
    outer: Option<usize>,
    edit: &RhythmEdit,
) -> Result<(), ndms_session::SessionError> {
    let rack = {
        let track = session.track_id(0).unwrap();
        session.device_id(track, DeviceKind::Instrument, 0).unwrap()
    };
    let request = RackEdit::EditRhythm {
        chain: 1,
        edit: edit.clone(),
    };
    let command = match outer {
        Some(outer_chain) => Command::EditNestedDrumRack {
            rack,
            outer_chain,
            edit: request,
        },
        None => Command::EditRack {
            rack,
            edit: request,
        },
    };
    session.apply(session.stamp(), &[command]).map(|_| ())
}

fn in_rack(session: &ProjectSession, outer: Option<usize>) -> RackRhythm {
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let root = session.rack_state(rack).unwrap();
    let rack = match outer {
        Some(outer) => root.chains[outer].instrument.payload.rack().unwrap(),
        None => &root,
    };
    RackRhythm::read(&rack.chains[1].instrument).unwrap()
}

fn play(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(doc, 48_000).unwrap();
    renderer.render(48_000, 128).unwrap().frames
}

fn edits() -> Vec<RhythmEdit> {
    let step = |on, velocity, accent| RhythmStep {
        on,
        velocity,
        accent,
    };
    vec![
        RhythmEdit::SelectVoice { voice: 1 },
        RhythmEdit::SetStep {
            voice: 1,
            index: 3,
            step: step(true, 0.9, true),
        },
        RhythmEdit::SetParameters {
            values: vec![(9, 0.25), (80, 0.75)],
        },
        RhythmEdit::AddVoiceFx { voice: 1, kind: 1 },
        RhythmEdit::AddVoiceFx { voice: 1, kind: 4 },
        RhythmEdit::SetVoiceFx {
            voice: 1,
            index: 1,
            values: vec![(1, 0.5)],
            bypassed: Some(true),
        },
        RhythmEdit::RemoveVoiceFx { voice: 1, index: 0 },
        RhythmEdit::MapMacro {
            index: 2,
            target: RhythmMacroDestination::Parameter { index: 40 },
            minimum: 0.2,
            maximum: 0.8,
        },
        RhythmEdit::SetMacro {
            index: 2,
            value: Some(1.0),
            name: Some("Punch".into()),
        },
        RhythmEdit::CopyBank { from: 0, to: 1 },
        RhythmEdit::ClearVoice { voice: 4 },
        RhythmEdit::SelectBank { bank: 1 },
        RhythmEdit::ClearBank { bank: 0 },
    ]
}

#[test]
fn f2013_every_edit_gives_a_chain_the_state_that_it_gives_a_track() {
    for (kind, outer) in RACKS {
        let mut session = session(kind, outer);
        let track = session.track_id(1).unwrap();
        let same = |session: &ProjectSession| {
            let chain = in_rack(session, outer);
            assert_eq!(chain.state().unwrap(), session.rhythm_state(track).unwrap());
            for voice in 0..8 {
                let expected = session.rhythm_voice_fx(track, voice).unwrap();
                assert_eq!(chain.voice_fx(voice).unwrap(), expected);
            }
            let expected = session.rhythm_macro_editor(track).unwrap();
            let macros = chain.macro_editor().unwrap();
            assert_eq!(macros.macros, expected.macros);
            assert_eq!(macros.effects, expected.effects);
        };
        same(&session);
        let mut before = Vec::new();
        for request in edits() {
            before.push(in_rack(&session, outer).state().unwrap());
            edit(&mut session, outer, &request).unwrap();
            session
                .apply(
                    session.stamp(),
                    &[Command::EditRhythm {
                        track,
                        edit: request.clone(),
                    }],
                )
                .unwrap();
            same(&session);
        }
        assert_eq!(in_rack(&session, outer).voice_fx(1).unwrap().len(), 1);
        // A modulated parameter keeps the value that its macro gave it.
        let link = &session.document().manifest()["tracks"][0]["cvLinks"][0];
        assert!((link["base"].as_f64().unwrap() - 0.8).abs() < 1e-6);

        let last = in_rack(&session, outer).state().unwrap();
        for state in before.iter().rev() {
            session.undo(session.stamp()).unwrap();
            session.undo(session.stamp()).unwrap();
            assert_eq!(&in_rack(&session, outer).state().unwrap(), state);
        }
        for _ in 0..2 * before.len() {
            session.redo(session.stamp()).unwrap();
        }
        assert_eq!(in_rack(&session, outer).state().unwrap(), last);
        same(&session);
    }
}

#[test]
fn f2013_the_edited_pattern_of_a_chain_is_heard_and_saved() {
    for (kind, outer) in RACKS {
        let mut session = session(kind, outer);
        let before = play(session.document());
        edit(&mut session, outer, &edits()[1]).unwrap();
        let after = play(session.document());
        assert!(after.iter().flatten().all(|sample| sample.is_finite()));
        assert_ne!(before, after, "{kind:?} {outer:?}");

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Chain Rhythm.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(
            in_rack(&reopened, outer).state().unwrap(),
            in_rack(&session, outer).state().unwrap()
        );
        assert_eq!(play(reopened.document()), after);
    }
}

#[test]
fn f2013_a_chain_refuses_what_only_a_track_has() {
    let mut session = session(RackKind::Instrument, None);
    let saved = session.document().manifest().clone();
    let sample = |sample| RhythmEdit::SetVoiceSource { voice: 0, sample };
    assert!(edit(&mut session, None, &sample(true)).is_err());
    edit(&mut session, None, &sample(false)).unwrap();
    let step = RhythmEdit::SelectVoice { voice: 9 };
    assert!(edit(&mut session, None, &step).is_err());
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    // The first chain is not a Rhythm.
    let other = Command::EditRack {
        rack,
        edit: RackEdit::EditRhythm {
            chain: 0,
            edit: RhythmEdit::ClearBank { bank: 0 },
        },
    };
    assert!(session.apply(session.stamp(), &[other]).is_err());
    assert_eq!(session.document().manifest(), &saved);
}
