// SPDX-License-Identifier: AGPL-3.0-only

use super::super::{DeviceParameterEdit, edit_parameters, instrument_raw};
use super::*;
use ndms_instruments::{Instrument, PENDULUM_SCOPE_VALUES};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackId};

fn waltz() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,
            "transport":{"timeSigNumerator":3,"timeSigDenominator":4}}))
        .unwrap()
}

#[test]
fn f2204_pendulum_reads_reverse_motion_then_the_previous_bar_from_the_instrument() {
    use ndms_engine::{LiveMidiKind, MidiWireEvent};
    let params = instrument_raw(8, &[]).unwrap();
    let mut synth =
        Instrument::prepare(&waltz(), &json!({"type":1,"instrument":{"kind":8}}), 48000).unwrap();
    let scope = synth.observe_synth_scope().unwrap();
    let read = || {
        let mut data = [0.; PENDULUM_SCOPE_VALUES];
        let n = scope.read(&mut data);
        let snapshot = PendulumSnapshot::read(&data[..n]).unwrap();
        readouts(&params, Some(&snapshot))
    };
    synth.set_transport(2.5, 12000., true);
    synth.set_automated_parameter(1, 0.25);
    synth.set_automated_parameter(6, 0.);
    let mut frames = [[0.; 2]; 4800];
    synth.process(
        &mut frames,
        &[MidiWireEvent {
            track: 0,
            role: 0,
            frame_offset: 0,
            channel: 0,
            kind: LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 61,
                velocity: 0.8,
            },
        }],
    );
    let live = read();
    assert_eq!(live["live"], true);
    assert_eq!(live["transportRolling"], true);
    assert_eq!(live["lastNote"], "C#4");
    assert_eq!(live["heldChord"], json!(["C#4"]));
    assert_eq!(live["activeVoices"], 4);
    assert_eq!(live["swingSeconds"], 0.5);
    assert_eq!(live["stepsPerBar"], 12);
    assert_eq!(live["barPosition"], 0.967);
    assert_eq!(
        live["balls"][0],
        json!({"index":0,"phase":0.8,"position":0.345,
        "note":"C#4","direction":"up","ratePercent":-50.,"secondsToWall":0.15,"justFired":true})
    );
    assert_eq!(
        live["barNotes"],
        json!([{"step":10,"note":"C#4","bar":"this"}])
    );
    synth.set_transport(3., 12000., true);
    synth.set_automated_parameter(1, 0.5);
    synth.process(&mut frames, &[]);
    let still = read();
    assert_eq!(still["balls"][0]["direction"], "still");
    assert_eq!(still["balls"][0]["secondsToWall"], -1.);
    assert_eq!(still["balls"][0]["justFired"], false);
    assert_eq!(
        still["barNotes"],
        json!([{"step":10,"note":"C#4","bar":"last"}])
    );
}

#[test]
fn f2204_pendulum_bar_follows_the_pinned_clock_through_loops_stops_and_sleep() {
    use ndms_engine::{LiveMidiKind, MidiWireEvent};
    let document = waltz();
    let mut synth =
        Instrument::prepare(&document, &json!({"type":1,"instrument":{"kind":8}}), 48000).unwrap();
    let params = instrument_raw(8, &[]).unwrap();
    for id in [9, 12] {
        synth.set_automated_parameter(id, 0.1);
    }
    let scope = synth.observe_synth_scope().unwrap();
    let chord = |on: bool| {
        [60, 67].map(|pitch| MidiWireEvent {
            track: 0,
            role: 0,
            frame_offset: 0,
            channel: 0,
            kind: if on {
                LiveMidiKind::NoteOn {
                    note_id: pitch.into(),
                    pitch,
                    velocity: 0.75,
                }
            } else {
                LiveMidiKind::NoteOff {
                    note_id: pitch.into(),
                    pitch,
                    velocity: 0,
                }
            },
        })
    };
    // Every reading is Nota's own: PendulumSynth.cpp through ReadPendulum. A loop keeps the
    // notes it will play over, a stop lets the clock run on, and sleep holds the last block.
    let looped = "CGCGGCCGCGGC";
    let filled = "CGCGGCGGCGGC";
    for (beat, blocks, playing, events, position, voices, last, this, bar) in [
        (
            2.5,
            160,
            true,
            &chord(true)[..],
            0.199,
            1,
            "C4",
            2,
            "GCCGCGCGCGGC",
        ),
        (3., 60, true, &[], 0.512, 1, "C4", 12, looped),
        (4.75, 10, false, &[], 0.597, 1, "G4", 12, filled),
        (3.5, 40, true, &chord(false)[..], 0.482, 0, "G4", 12, filled),
        (9., 60, true, &[], 0.482, 0, "G4", 12, filled),
    ] {
        for block in 0..blocks {
            let moved = if playing {
                f64::from(block) * 512. / 20_000.
            } else {
                0.
            };
            synth.set_transport(beat + moved, 20_000., playing);
            synth.process(&mut [[0.; 2]; 512], if block == 0 { events } else { &[] });
        }
        let mut data = [0.; PENDULUM_SCOPE_VALUES];
        let n = scope.read(&mut data);
        let snapshot = PendulumSnapshot::read(&data[..n]).unwrap();
        let live = readouts(&params, Some(&snapshot));
        let at = format!("from beat {beat}");
        assert_eq!(live["barPosition"], position, "{at}");
        assert_eq!(live["stepsPerBar"], 12, "{at}");
        assert_eq!(live["transportRolling"], playing, "{at}");
        assert_eq!(live["activeVoices"], voices, "{at}");
        assert_eq!(live["lastNote"], last, "{at}");
        let notes: Vec<_> = bar
            .chars()
            .enumerate()
            .map(|(step, note)| {
                let age = if step < this { "this" } else { "last" };
                json!({"step":step,"note":format!("{note}4"),"bar":age})
            })
            .collect();
        assert_eq!(live["barNotes"], json!(notes), "{at}");
    }
}

fn session() -> (ProjectSession, TrackId) {
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":8}}]}))
        .unwrap();
    let session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    (session, track)
}

fn stage(session: &mut ProjectSession, track: TrackId) -> DeviceParameterEdit {
    let mut staged = None;
    let args = json!({"device":{"track":track,"chain":"instrument"},
        "values":{"hold":true,"restart":true}});
    edit_parameters(
        &args,
        session,
        session.stamp(),
        crate::TransportView::default(),
        &Default::default(),
        |_, edit| {
            staged = Some(edit);
            Ok(())
        },
    )
    .unwrap();
    staged.unwrap()
}

#[test]
fn f2204_reset_fires_on_the_current_processor_and_never_on_a_replacement() {
    let (mut session, track) = session();
    let doc = session.document();
    let mut instrument = Instrument::prepare(doc, &doc.manifest()["tracks"][0], 48000).unwrap();
    let actions = instrument.enable_actions().unwrap();
    let observer = instrument.observe_synth_scope().unwrap();
    let phase = || {
        let mut scope = [0.; PENDULUM_SCOPE_VALUES];
        let n = observer.read(&mut scope);
        PendulumSnapshot::read(&scope[..n]).unwrap().balls[0].phase
    };
    let mut frames = [[0.; 2]; 1024];
    instrument.process(&mut frames, &[]);
    let first = phase();
    assert!(first > 0.);
    instrument.process(&mut frames, &[]);
    assert!(phase() > first);
    stage(&mut session, track)
        .commit_with_playback(
            &mut session,
            None,
            |_| false,
            |_, id, chain| {
                assert_eq!((id, chain), (track, None));
                (Some(actions.clone()), None)
            },
        )
        .unwrap();
    instrument.process(&mut frames, &[]);
    assert_eq!(phase(), first);
    let stale = stage(&mut session, track);
    for kind in [2, 8] {
        session
            .apply(
                session.stamp(),
                &[Command::ReplaceBuiltinInstrument { track, kind }],
            )
            .unwrap();
    }
    let stamp = session.stamp();
    assert!(
        stale
            .commit_with_playback(
                &mut session,
                None,
                |_| false,
                |_, _, _| panic!("a stale edit must not resolve another queue")
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    instrument.process(&mut frames, &[]);
    assert!(phase() > first);
}

/// PendulumSynth.cpp:197-200 puts the balls back and clears the control wherever it plays.
#[test]
fn f1189_reset_in_a_rack_fires_each_time_and_is_never_saved() {
    use ndms_racks::{Chain, InstrumentRack, RackKind, RackState};
    use ndms_session::DeviceKind;

    let mut rack = RackState::empty(RackKind::Instrument);
    let mut chain = Chain::default();
    chain.instrument.kind = KIND;
    rack.chains = vec![chain];
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":reference}}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let state = session.rack_state(rack).unwrap();
    let tempo = ndms_transport::TempoMap::constant(120.).unwrap();
    let mut playing =
        InstrumentRack::prepare(session.document(), &state, 48_000, 1024, &tempo).unwrap();
    let readback = playing.observe();
    let sender = readback.instrument_actions(0).unwrap();
    let phase = || {
        let mut scope = [0.; PENDULUM_SCOPE_VALUES];
        let n = readback.instrument_scope(0, &mut scope);
        PendulumSnapshot::read(&scope[..n]).unwrap().balls[0].phase
    };
    let mut frames = [[0.; 2]; 1024];
    let context = ndms_effects::ProcessContext {
        start_frame: 0,
        beat: 0.,
        bpm: 120.,
        playing: false,
        beats_per_bar: 4.,
        sidechain: None,
    };
    let mut render = || playing.process(&mut frames, &[], context);
    render();
    let first = phase();
    assert!(first > 0.);
    for round in 0..2 {
        render();
        assert!(phase() > first, "{round}");
        let mut staged = None;
        let args = json!({
            "device":{"track":track,"chain":"instrument","rack":{"chain":0,"kind":"instrument"}},
            "raw":[{"id":"reset","value":1}],
        });
        let transport = crate::TransportView::default();
        let stamp = session.stamp();
        edit_parameters(
            &args,
            &mut session,
            stamp,
            transport,
            &Default::default(),
            |_, edit| {
                staged = Some(edit);
                Ok(())
            },
        )
        .unwrap();
        staged
            .unwrap()
            .commit_with_playback(
                &mut session,
                None,
                |_| false,
                |_, id, chain| {
                    assert_eq!((id, chain), (track, Some(0)));
                    (Some(sender.clone()), None)
                },
            )
            .unwrap();
        render();
        assert_eq!(phase(), first, "{round}");
        let state = session.rack_state(rack).unwrap();
        let saved = state.chains[0].instrument.payload.bytes();
        let saved = saved.filter(|bytes| !bytes.is_empty());
        let values = ndms_instruments::parameter_values(KIND, saved).unwrap();
        assert_eq!(values[RESET], 0., "{round}");
    }
}

#[test]
fn f2204_reset_records_one_frame_with_other_edits_and_rejects_a_busy_queue() {
    let (mut session, track) = session();
    let before = session.document().manifest().clone();
    let original = session.stamp();
    let mut synth = Instrument::prepare(session.document(), &before["tracks"][0], 48000).unwrap();
    let sender = synth.enable_actions().unwrap();
    let commit = |session: &mut ProjectSession, end| {
        stage(session, track).commit_with_playback(
            session,
            Some(0.25),
            |_| false,
            |_, _, _| (Some(sender.clone()), Some(end)),
        )
    };
    for _ in 0..20 {
        assert!(commit(&mut session, 0.25).is_err());
    }
    assert_eq!(session.stamp(), original);
    let end = 6001. / 24000.;
    commit(&mut session, end).unwrap();
    let after = session.document().manifest().clone();
    let lanes = after["tracks"][0]["automation"].as_array().unwrap();
    assert_eq!(lanes.len(), 2);
    let reset = lanes
        .iter()
        .find(|lane| lane["pluginParamId"] == "reset")
        .unwrap();
    let points = reset["points"].as_array().unwrap();
    assert_eq!(points.len(), 3);
    assert_eq!(points[1]["beat"], 0.25);
    assert_eq!(points[1]["value"], 1.);
    assert_eq!(points[2]["beat"], end);
    assert_eq!(points[2]["value"], 0.);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    for _ in 0..32 {
        if !sender.enqueue(ndms_instruments::PENDULUM_RESET_PHASE, 0, 1.) {
            break;
        }
    }
    assert!(commit(&mut session, end).is_err());
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}
