// SPDX-License-Identifier: AGPL-3.0-only

//! What happens to the edited device itself, on a track and in a rack.
//!
//! Nota sets a control on the running device (devices/EngineDeviceParams.cpp 116,
//! `deviceSetParam`). A rack edit forks the rack and shares its devices
//! (modules/devices/src/racks/RackCore.cpp 125-171, `forkFrom`).

use ndms_engine::{EffectObserver, GraphIdentity, GraphMap, StripIds};
use ndms_project::PreparedAudio;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use serde_json::Value;

use super::*;

const BLOCK: usize = 128;
const EDIT_AT: usize = 100 * BLOCK;
const AFTER: usize = 200 * BLOCK;

/// A song whose clip is a burst of noise that is over before the edit, unless `fed`.
fn song(fed: bool) -> (ProjectDocument, Value) {
    let mut pcm = silent().render(131_072, 128).unwrap();
    for (i, frame) in pcm.frames.iter_mut().enumerate() {
        if fed || i < 9_000 {
            *frame = [
                ((i * 17 % 73) as f32 - 36.0) / 128.0,
                ((i * 13 % 51) as f32 - 25.0) / 128.0,
            ];
        }
    }
    let asset = PreparedAudio::stage(pcm.into(), 2).unwrap();
    let clip = json!([{"sample":asset.path(),"startBeat":0.0}]);
    let document = ProjectDocument::new()
        .with_prepared_audio_asset(asset)
        .unwrap();
    (document, clip)
}

fn with_track(document: &ProjectDocument, track: Value) -> ProjectDocument {
    document
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[track]}))
        .unwrap()
}

fn with_rack(
    document: &ProjectDocument,
    rack: &RackState,
    track: impl Fn(Value) -> Value,
) -> ProjectDocument {
    let (document, state) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
    let kind = match rack.kind {
        RackKind::Instrument => 3,
        RackKind::Drum => 4,
        RackKind::Audio | RackKind::Midi => 5,
    };
    with_track(
        &document,
        track(json!({"kind":kind,"builtinKind":kind,"state":state})),
    )
}

/// A device without a `testId` keeps its place on its track in the edit.
fn map(old: &ProjectDocument, next: &ProjectDocument) -> GraphMap {
    let strips = |document: &ProjectDocument| -> Vec<StripIds> {
        let tracks = document.manifest()["tracks"].as_array().unwrap();
        let known = |row: &Value, place| row["testId"].as_u64().unwrap_or(place as u64);
        let rows = |track: u64, rows: &Value| {
            let rows = rows.as_array().into_iter().flatten().enumerate();
            rows.map(|(place, row)| known(row, ((track as usize + 1) << 32) | place))
                .collect()
        };
        (tracks.iter().enumerate())
            .map(|(place, track)| {
                let id = known(track, place);
                StripIds {
                    id,
                    instrument: known(&track["instrument"], place),
                    midi: rows(id, &track["midiEffects"]),
                    effects: rows(id, &track["devices"]),
                }
            })
            .collect()
    };
    let (old_ids, next_ids) = (strips(old), strips(next));
    let graph = |document, tracks| GraphIdentity {
        document,
        tracks,
        master: &[],
    };
    GraphMap::new(graph(old, &old_ids), graph(next, &next_ids))
}

fn render(audio: &mut ndms_realtime::AudioEndpoint, frames: usize) -> Vec<[f32; 2]> {
    let mut pcm = vec![[0.0; 2]; frames];
    for block in pcm.chunks_mut(BLOCK) {
        assert_eq!(memory_operations(|| audio.process(block)), (0, 0));
    }
    pcm
}

/// Play the first document, and publish each other document after `EDIT_AT` more frames.
fn play_through(documents: &[&ProjectDocument]) -> Vec<Vec<[f32; 2]>> {
    publish_each(documents, |_| {})
}

/// The same with the second scene launched.
fn launched(documents: &[&ProjectDocument]) -> Vec<Vec<[f32; 2]>> {
    publish_each(documents, |control| {
        super::edit_continuity::launch(control, documents[0]);
    })
}

fn publish_each(
    documents: &[&ProjectDocument],
    prepare: impl Fn(&mut ndms_realtime::Control),
) -> Vec<Vec<[f32; 2]>> {
    let first = Renderer::prepare(documents[0], RATE).unwrap();
    let (mut control, mut audio) = connect(first, FIRST);
    prepare(&mut control);
    control.play();
    let mut spans = vec![render(&mut audio, EDIT_AT)];
    for (index, pair) in documents.windows(2).enumerate() {
        let next = Renderer::prepare(pair[1], RATE).unwrap();
        let stamp = revision(index as u64 + 1);
        (control.publish_edit(stamp, next, map(pair[0], pair[1]))).unwrap();
        spans.push(render(&mut audio, EDIT_AT));
        assert_eq!(control.snapshot().stamp, stamp);
        control.reclaim();
    }
    spans.push(render(&mut audio, AFTER));
    spans
}

/// The song without any edit.
fn render_plain(document: &ProjectDocument) -> Vec<[f32; 2]> {
    let (mut control, mut audio) = connect(Renderer::prepare(document, RATE).unwrap(), FIRST);
    control.play();
    render(&mut audio, 2 * EDIT_AT)
}

fn assert_same(actual: &[[f32; 2]], expected: &[[f32; 2]], name: &str) {
    let peak = |pcm: &[[f32; 2]]| pcm.iter().flatten().fold(0.0_f32, |p, s| p.max(s.abs()));
    assert!(peak(expected) > 1e-4, "{name}: the reference is silent");
    let frame = actual.iter().zip(expected).position(|(a, b)| a != b);
    assert_eq!(
        frame,
        None,
        "{name}: peak {} and {}",
        peak(actual),
        peak(expected)
    );
}

/// Report every failing case of a table at once.
fn each_case<T: std::fmt::Debug + std::panic::RefUnwindSafe>(
    cases: &[T],
    check: impl Fn(&T) + std::panic::RefUnwindSafe,
) {
    let failed: Vec<_> = (cases.iter())
        .filter(|case| std::panic::catch_unwind(|| check(case)).is_err())
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn an_effect_in_a_rack_takes_a_control_edit_like_the_same_effect_on_the_track() {
    // Reverb, Delay and Chamber ring on after their input. Phaser, Strata and Fusion need one.
    each_case(
        &[
            (2, 0, false),
            (3, 1, false),
            (20, 0, false),
            (24, 0, true),
            (15, 0, true),
            (29, 0, true),
        ],
        |&(kind, index, fed)| {
            let (document, clip) = song(fed);
            let parameters = ndms_effects::builtin_parameters(kind).unwrap();
            let mut params: Vec<f32> = parameters.iter().map(|p| p.default).collect();
            let direct = |params: &[f32]| {
                let device = json!({"builtinKind":kind,"params":params});
                with_track(
                    &document,
                    json!({"type":0,"audioClips":clip,"devices":[device]}),
                )
            };
            let racked = |params: &[f32]| {
                let mut rack = RackState::empty(RackKind::Audio);
                rack.chains.push(Chain {
                    effects: vec![Child {
                        kind: kind as i32,
                        params: params.to_vec(),
                        ..Child::default()
                    }],
                    ..Chain::default()
                });
                with_rack(
                    &document,
                    &rack,
                    |device| json!({"type":0,"audioClips":clip,"devices":[device]}),
                )
            };
            let old = params.clone();
            let info = parameters[index];
            params[index] = info.minimum + (info.maximum - info.minimum) * 0.7;
            assert_ne!(old, params);
            let expected = play_through(&[&direct(&old), &direct(&params)]);
            let actual = play_through(&[&racked(&old), &racked(&params)]);
            for (span, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
                assert_same(actual, expected, &format!("effect {kind}, span {span}"));
            }
        },
    );
}

fn instrument_state(kind: i32, value: Option<f32>) -> Vec<u8> {
    let values = ndms_instruments::parameter_values(kind, None).unwrap();
    ndms_instruments::with_parameter_value(kind, None, 0, value.unwrap_or(values[0])).unwrap()
}

fn held(instrument: Value) -> Value {
    json!({"type":1,"instrument":instrument,"midiClips":[{"startBeat":0.0,"lengthBeats":16.0,
        "notes":[{"pitch":60,"length":16.0},{"pitch":67,"length":16.0}]}]})
}

#[test]
fn an_instrument_in_a_rack_keeps_its_voices_like_the_same_instrument_on_the_track() {
    // Synth, Aurora, Volt, Bass, Pendulum, Operator, Flux, Monolith, Pentad, Consort and Keys.
    each_case(&[0, 5, 6, 7, 8, 9, 11, 13, 14, 15, 16], |&kind| {
        let direct = |value| {
            let state = instrument_state(kind, value);
            let (document, state) = ProjectDocument::new().with_plugin_state(&state).unwrap();
            with_track(&document, held(json!({"kind":kind,"state":state})))
        };
        let racked = |value| {
            let mut rack = RackState::empty(RackKind::Instrument);
            rack.chains.push(Chain {
                instrument: Child {
                    kind,
                    payload: Payload::Bytes(instrument_state(kind, value)),
                    ..Child::default()
                },
                ..Chain::default()
            });
            with_rack(&ProjectDocument::new(), &rack, held)
        };
        let expected = play_through(&[&direct(None), &direct(Some(0.7))]);
        let actual = play_through(&[&racked(None), &racked(Some(0.7))]);
        for (span, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            assert_same(actual, expected, &format!("instrument {kind}, span {span}"));
        }
    });
}

type RackEdit = (&'static str, fn(&mut RackState));

#[test]
fn rack_edits_leave_the_other_chains_and_devices_playing() {
    let chain = |effects: &[i32]| Chain {
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        effects: (effects.iter())
            .map(|&kind| Child {
                kind,
                ..Child::default()
            })
            .collect(),
        ..Chain::default()
    };
    let muted = || Chain {
        mute: true,
        ..chain(&[2])
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains = vec![muted(), chain(&[3, 25])];
    let edits: [RackEdit; 7] = [
        ("add a chain", |rack| {
            let copy = rack.chains[0].clone();
            rack.chains.insert(0, copy);
        }),
        ("delete a chain", |rack| drop(rack.chains.remove(0))),
        ("move a chain", |rack| rack.chains.swap(0, 1)),
        ("replace an instrument", |rack| {
            rack.chains[0].instrument.kind = 9
        }),
        ("add an effect", |rack| {
            rack.chains[0].effects.push(Child {
                kind: 3,
                ..Child::default()
            })
        }),
        ("bypass an effect", |rack| {
            rack.chains[0].effects[0].bypassed = true
        }),
        ("rename a macro", |rack| rack.macro_names[0] = "Tone".into()),
    ];
    let document = |rack: &RackState| with_rack(&ProjectDocument::new(), rack, held);
    let before = document(&rack);
    let expected = play_through(&[&before, &before]);
    each_case(&edits.map(|edit| edit.0), |name| {
        let mut next = rack.clone();
        edits.iter().find(|edit| edit.0 == *name).unwrap().1(&mut next);
        let actual = play_through(&[&before, &document(&next)]);
        for (span, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            assert_same(actual, expected, &format!("{name}, span {span}"));
        }
    });
}

#[test]
fn a_bypassed_effect_holds_its_tail_until_it_runs_again() {
    // render/RenderGraphExecutor.cpp 109-129 skips a bypassed device and never resets it.
    let (document, clip) = song(false);
    let track = |bypassed| {
        let device = json!({"builtinKind":3,"params":[375.0,0.7,1.0],"bypassed":bypassed});
        with_track(
            &document,
            json!({"type":0,"audioClips":clip,"devices":[device]}),
        )
    };
    let (on, off) = (track(false), track(true));
    let expected = play_through(&[&on, &on]).concat();
    let spans = play_through(&[&on, &off, &on]);
    assert!(
        spans[1].iter().all(|frame| *frame == [0.0; 2]),
        "a bypassed delay is dry"
    );
    let resumed = spans[2..].concat();
    let shifted = &expected[EDIT_AT..];
    let frames = resumed.len().min(shifted.len());
    assert_same(&resumed[..frames], &shifted[..frames], "delay");
}

fn with_tracks(tracks: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks}))
        .unwrap()
}

fn peak(pcm: &[[f32; 2]]) -> f32 {
    pcm.iter().flatten().fold(0.0, |peak, s| peak.max(s.abs()))
}

#[test]
fn an_instrument_moved_to_another_track_ends_its_notes() {
    // render/RenderBlockLoop.cpp 453-470 calls `allNotesOff`, which cuts the voices
    // (devices/src/instruments/synth/Synth.h 106-111).
    let notes = held(json!({"kind":0,"testId":7}));
    let empty = json!({"type":1,"instrument":{"kind":-2,"testId":8}});
    let mut moved = notes.clone();
    moved["instrument"] = empty["instrument"].clone();
    let mut target = empty.clone();
    target["instrument"] = notes["instrument"].clone();
    let before = with_tracks(json!([notes, empty]));
    let after = with_tracks(json!([moved, target]));
    let spans = play_through(&[&before, &after]);
    assert!(peak(&spans[0]) > 1e-3, "the note plays before the move");
    assert_eq!(peak(&spans[1]), 0.0);
}

#[test]
fn a_changed_midi_chain_plays_the_held_notes_again_and_leaves_none_behind() {
    let track = |chain: Value| {
        let mut track = held(json!({"kind":0}));
        track["midiClips"][0]["notes"] = json!([{"pitch":60,"length":1.0}]);
        track["midiEffects"] = chain;
        with_track(&ProjectDocument::new(), track)
    };
    // One beat is 24000 frames, and the edit lands at 12800.
    let plain = track(json!([]));
    let arpeggiated = track(json!([{"kind":0}]));
    for (old, next) in [(&plain, &arpeggiated), (&arpeggiated, &plain)] {
        let spans = play_through(&[old, next]);
        assert!(
            peak(&spans[1][BLOCK..8 * BLOCK]) > 1e-3,
            "the held note is lost"
        );
        assert!(peak(&spans[2][AFTER - BLOCK..]) < 1e-4, "a note is stuck");
    }
}

/// The notes that a Note Color hears after each document, as its card shows them.
fn heard_keys(documents: &[&ProjectDocument]) -> Vec<f32> {
    let mut previous: Option<(Renderer, &ProjectDocument, EffectObserver)> = None;
    let mut heard = Vec::new();
    for &document in documents {
        let mut next = Renderer::prepare(document, RATE).unwrap();
        let racks = next.observe_racks();
        let observer = match racks.first() {
            Some(rack) => rack.readback.effect(0, 0).cloned(),
            None => next.observe_effects().remove(0).observer,
        };
        let observer = observer.unwrap();
        if let Some((old, before, watched)) = &mut previous {
            observer.follow(watched);
            assert!(next.continue_from(old, &map(before, document)));
        }
        next.process(&mut [[0.0; 2]; 4 * BLOCK]);
        let mut scope = [0.0; 1027];
        assert_eq!(observer.read_scope(&mut scope), 1027);
        heard.push(scope[1026]);
        previous = Some((next, document, observer));
    }
    heard
}

#[test]
fn a_key_input_hears_the_notes_that_its_source_holds() {
    // Nota keeps the held keys with the source track (render/RenderMidiAndSynth.cpp 758-790), and
    // an effect without a source hears none (render/RenderSessionAndMonitor.cpp 481-485).
    let source = |pitch: u8| {
        let mut source = held(json!({"kind":0}));
        source["midiClips"][0]["notes"][0]["pitch"] = json!(pitch);
        source
    };
    let song = |devices: Value, keys: Value| json!([{"type":0,"devices":devices,"nestedSidechains":keys}, source(60), source(62)]);
    let direct = |key: i64| {
        with_tracks(song(
            json!([{"builtinKind":27,"sidechainSource":key}]),
            json!([]),
        ))
    };
    let rack = rack_of(RackKind::Audio, None, &[], &[27]);
    let (racked, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let racked = |key: i64| {
        let keys = json!([{"host":0,"chain":0,"slot":0,"source":key}]);
        let tracks = song(json!([{"builtinKind":5,"state":state}]), keys);
        let project = json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks});
        racked.with_manifest(project).unwrap()
    };
    let none = 0.0;
    let (c_and_g, d_and_g) = ((1 | 1 << 7) as f32, (1 << 2 | 1 << 7) as f32);
    let expected = [none, c_and_g, d_and_g, none];
    let documents = [direct(-1), direct(1), direct(2), direct(-1)];
    assert_eq!(heard_keys(&documents.each_ref()), expected);
    let documents = [racked(-1), racked(1), racked(2), racked(-1)];
    assert_eq!(heard_keys(&documents.each_ref()), expected);
}

#[test]
fn writing_out_the_default_synth_keeps_its_notes() {
    let song = |instrument| with_track(&ProjectDocument::new(), held(instrument));
    let explicit = song(json!({"kind":0}));
    for implicit in [song(json!({})), song(Value::Null)] {
        let plain = play_through(&[&implicit, &implicit]);
        let edited = play_through(&[&implicit, &explicit, &implicit]);
        assert_same(&edited[1], &plain[1], "the default synth");
    }
}

#[test]
fn deleted_devices_fall_silent_and_added_devices_start_empty() {
    let (document, clip) = song(false);
    let track = |devices: Value| {
        with_track(
            &document,
            json!({"type":0,"audioClips":clip,"devices":devices}),
        )
    };
    let delay = json!({"builtinKind":3,"testId":1});
    let (with, without) = (track(json!([delay])), track(json!([])));
    let expected = play_through(&[&with, &with]);
    assert!(peak(&expected[1]) > 1e-3, "the delay rings on");
    assert_eq!(peak(&play_through(&[&with, &without])[1]), 0.0);
    assert_eq!(peak(&play_through(&[&without, &with])[1]), 0.0);
    // The look of the card is not part of the device.
    let folded = track(json!([{"builtinKind":3,"testId":1,"folded":true,"preset":"Mine"}]));
    assert_eq!(play_through(&[&with, &folded])[1], expected[1]);
    // Another device of the same kind in the same place is a new one
    // (devices/EngineDevices.cpp 602 and 654).
    let replaced = track(json!([{"builtinKind":3,"testId":2}]));
    assert_eq!(peak(&play_through(&[&with, &replaced])[1]), 0.0);
}

#[test]
fn scene_edits_leave_the_launched_slots_playing() {
    // session/EngineSessionScenes.cpp 261-326 moves the players to the new rows.
    let slot = |scene: u64, pitch: u8| json!({"scene":scene,"lengthBeats":4.0,"notes":[{"pitch":pitch,"length":3.0}]});
    let song = |rows: &[u64], count: usize| {
        // `rows` gives the new scene of the slots that were stored in scenes 0, 1 and 2.
        let slots: Vec<_> = (rows.iter().zip([48, 60, 72]))
            .filter(|(row, _)| **row < 8)
            .map(|(row, pitch)| slot(*row, pitch))
            .collect();
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"sceneCount":count,"transport":{"bpm":120},
                "session":{"launchQuant":0},
                "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":slots}]
            }))
            .unwrap()
    };
    let before = song(&[0, 1, 2], 3);
    let expected = launched(&[&before, &before]);
    each_case(
        &[
            ("insert a scene first", [1, 2, 3], 4),
            ("insert a scene below", [0, 1, 3], 4),
            ("delete the scene above", [9, 0, 1], 2),
            ("delete the scene below", [0, 1, 9], 2),
            ("move the scene last", [0, 2, 1], 3),
            ("move the scene first", [1, 0, 2], 3),
        ],
        |(name, rows, count)| {
            let actual = launched(&[&before, &song(rows, *count)]);
            for (span, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
                assert_same(actual, expected, &format!("{name}, span {span}"));
            }
        },
    );
    // Deleting the scene that plays ends its slot.
    let deleted = launched(&[&before, &song(&[0, 9, 1], 2)]);
    assert!(peak(&deleted[2][AFTER - BLOCK..]) < 1e-4);
}

#[test]
fn an_edit_that_moves_the_tempo_continues_nothing() {
    // The beat under the playhead is another one, so the two schedules do not line up.
    let song = |bpm| {
        let mut manifest = with_tracks(json!([held(json!({"kind":0}))]))
            .manifest()
            .clone();
        manifest["transport"]["bpm"] = json!(bpm);
        ProjectDocument::new().with_manifest(manifest).unwrap()
    };
    let (old, next) = (song(120), song(90));
    let actual = play_through(&[&old, &next]);
    let (mut control, mut audio) = connect(Renderer::prepare(&old, RATE).unwrap(), FIRST);
    control.play();
    render(&mut audio, EDIT_AT);
    (control.publish(revision(1), Renderer::prepare(&next, RATE).unwrap())).unwrap();
    assert_same(&actual[1], &render(&mut audio, EDIT_AT), "tempo");
}

/// Every device keeps its state while another track comes and goes in front of its own.
#[test]
fn every_built_in_device_plays_on_through_edits_of_another_track() {
    #[derive(Clone, Copy, Debug)]
    enum Device {
        Instrument(i64),
        Midi(i64),
        Effect(u32),
    }
    let instruments = [0, 1, 2, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18];
    // The racks and the Custom effect have tests of their own.
    let effects = (0..).take_while(|&kind| ndms_effects::builtin_parameters(kind).is_some());
    let devices: Vec<_> = (instruments.into_iter().map(Device::Instrument))
        .chain((0..6).map(Device::Midi))
        .chain(
            effects
                .filter(|kind| ![5, 28].contains(kind))
                .map(Device::Effect),
        )
        .collect();
    assert!(devices.len() > 45, "{}", devices.len());
    let (document, clip) = song(true);
    let other = json!({"type":1,"testId":77,"instrument":{"kind":0,"testId":77}});
    each_case(&devices, |device| {
        let mut track = match *device {
            Device::Instrument(kind) => {
                let mut track = held(json!({"kind":kind,"testId":1,
                    "sampler":{"sample":clip[0]["sample"],"root":60}}));
                // A drum rings for a moment only, so some play right before each edit.
                let hits = (0..64).map(|step| {
                    json!({"pitch":36 + step % 4,"start":f64::from(step) * 0.11,"length":0.1})
                });
                let notes = track["midiClips"][0]["notes"].as_array_mut().unwrap();
                notes.extend(hits);
                track
            }
            Device::Midi(kind) => {
                let mut track = held(json!({"kind":0,"testId":1}));
                track["midiEffects"] = json!([{"kind":kind,"testId":2}]);
                track
            }
            Device::Effect(kind) => json!({"type":0,"audioClips":clip,
                "devices":[{"builtinKind":kind,"testId":2}]}),
        };
        track["testId"] = json!(1);
        let song = |tracks: Value| {
            (document.with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},"tracks":tracks})))
            .unwrap()
        };
        let alone = song(json!([track]));
        let joined = song(json!([other, track]));
        let expected = play_through(&[&alone]);
        let actual = play_through(&[&alone, &joined, &alone]);
        let expected = expected.concat();
        assert_same(&actual.concat()[..expected.len()], &expected, "device");
    });
}

/// A key that closes a loop hears the block before (render/RenderSessionAndMonitor.cpp 460-470),
/// so the graph holds that block. Nota finds it by the source and the part.
#[test]
fn looped_keys_follow_their_chains_and_another_part_starts_from_silence() {
    let compressor = json!([-35.0, 8.0, 0.1, 20.0, 0.0, 0.0, 100.0, 1.0]);
    let quiet = Chain {
        mute: true,
        ..Chain::default()
    };
    let song = |shift: usize, part: Option<usize>| {
        let mut parts = RackState::empty(RackKind::Instrument);
        parts.chains = vec![quiet.clone(); shift];
        parts.chains.extend([0, 9].map(|kind| Chain {
            instrument: Child {
                kind,
                ..Child::default()
            },
            ..Chain::default()
        }));
        let mut inner = RackState::empty(RackKind::Audio);
        inner.chains = vec![quiet.clone(); shift];
        inner.chains.push(Chain {
            effects: vec![Child {
                kind: 1,
                params: serde_json::from_value(compressor.clone()).unwrap(),
                ..Child::default()
            }],
            ..Chain::default()
        });
        let document = ProjectDocument::new();
        let (document, parts) = document
            .with_plugin_state(&parts.encode().unwrap())
            .unwrap();
        let (document, inner) = document
            .with_plugin_state(&inner.encode().unwrap())
            .unwrap();
        let part = part.map_or(-1, |part| (part + shift) as i64);
        let mut keyed = held(json!({"kind":0}));
        keyed["devices"] = json!([{"builtinKind":5,"state":inner}]);
        keyed["nestedSidechains"] = json!([
            {"host":0,"chain":shift,"slot":0,"source":1,"part":part,"tapPre":true}]);
        let mut source = held(json!({"kind":3,"state":parts}));
        source["devices"] = json!([{"builtinKind":1,"params":compressor,
            "sidechainSource":0,"sidechainTapPre":true}]);
        (document.with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120},"tracks":[keyed, source]})))
        .unwrap()
    };
    let prepare = |document: &ProjectDocument| Renderer::prepare(document, RATE).unwrap();
    let play = |renderer: &mut Renderer| renderer.render(EDIT_AT, BLOCK).unwrap().frames;
    // Play the first song, then the others in turn without a block between them.
    let edited = |songs: &[&ProjectDocument]| {
        let mut graph = prepare(songs[0]);
        play(&mut graph);
        for pair in songs.windows(2) {
            let mut next = prepare(pair[1]);
            assert!(next.continue_from(&mut graph, &map(pair[0], pair[1])));
            graph = next;
        }
        play(&mut graph)
    };
    for part in [None, Some(0), Some(1)] {
        let name = format!("part {part:?}");
        let (old, moved) = (song(0, part), song(1, part));
        let plain = &render_plain(&old)[EDIT_AT..];
        assert_same(&edited(&[&old, &old]), plain, &name);
        assert_same(&edited(&[&old, &moved]), plain, &name);
    }
    // Without the output of the source track, only the key of the first track is heard.
    let keyed_alone = |part, keyed: bool| {
        let song = song(0, Some(part));
        let mut manifest = song.manifest().clone();
        manifest["tracks"][1]["volume"] = json!(0.0);
        if !keyed {
            manifest["tracks"][0]["nestedSidechains"] = json!([]);
        }
        song.with_manifest(manifest).unwrap()
    };
    let (first, second) = (keyed_alone(0, true), keyed_alone(1, true));
    let off = keyed_alone(0, false);
    let fresh = edited(&[&first, &off, &second]);
    assert_same(&edited(&[&first, &second]), &fresh, "another part");
    assert_ne!(fresh, edited(&[&first, &first]));
}

#[test]
fn an_edit_of_one_rhythm_voice_leaves_the_ringing_voices_alone() {
    // Nota sets the control on the running kit (devices/EngineDeviceParams.cpp 116). The last
    // voice is first hit after the edit, so the edited kit sounds as if it always had the value.
    const LAST_VOICE_LEVEL: usize = 7 * 7 + 5;
    let song = |level| {
        let state = ndms_instruments::with_parameter_value(12, None, LAST_VOICE_LEVEL, level);
        let (document, state) = ProjectDocument::new()
            .with_plugin_state(&state.unwrap())
            .unwrap();
        let mut track = held(json!({"kind":12,"state":state}));
        track["midiClips"][0]["notes"] = json!([
            {"pitch":36,"start":0.5,"length":0.1},
            {"pitch":41,"start":0.75,"length":0.1},
            {"pitch":36,"start":0.9,"length":0.1},
        ]);
        with_track(&document, track)
    };
    let (loud, quiet) = (song(0.8), song(0.1));
    let actual = play_through(&[&loud, &quiet]);
    assert_same(&actual[0], &render_plain(&loud)[..EDIT_AT], "before");
    let expected = &render_plain(&quiet)[EDIT_AT..];
    assert_ne!(
        expected,
        &render_plain(&loud)[EDIT_AT..],
        "the voice is heard"
    );
    assert_same(&actual[1], expected, "after");
}

#[test]
fn another_rate_or_another_song_continues_nothing_and_leaves_the_old_graph_alone() {
    let song = with_tracks(json!([held(json!({"kind":0}))]));
    let prepare = |document, rate| Renderer::prepare(document, rate).unwrap();
    let play = |renderer: &mut Renderer| renderer.render(EDIT_AT, BLOCK).unwrap().frames;
    let mut plain = prepare(&song, RATE);
    let mut playing = prepare(&song, RATE);
    assert_eq!(play(&mut playing), play(&mut plain));

    let kept = GraphMap::in_place(&song, &song);
    let mut slower = prepare(&song, 44_100);
    assert!(!slower.continue_from(&mut playing, &kept));
    assert_eq!(play(&mut slower), play(&mut prepare(&song, 44_100)));

    let other = with_tracks(json!([]));
    assert!(!prepare(&other, RATE).continue_from(&mut playing, &kept));
    assert_eq!(
        play(&mut playing),
        play(&mut plain),
        "the old graph plays on"
    );
}

/// Nota does not chase the held notes (render/RenderBlockLoop.cpp 477-499).
#[test]
fn a_replaced_instrument_waits_for_its_next_note() {
    let track = |kind: u32, held: u8| {
        with_tracks(json!([
            {"type":1,"instrument":{"kind":kind,"testId":kind},"midiClips":[
                {"startBeat":0.0,"lengthBeats":16.0,"notes":[
                    {"pitch":held,"start":0.0,"length":16.0},
                    {"pitch":67,"start":1.5,"length":0.5}]}]}
        ]))
    };
    // One edit can also change the note that is held, as a new output channel does.
    for held in [60, 62] {
        let spans = play_through(&[&track(0, 60), &track(5, held)]);
        assert!(peak(&spans[0]) > 1e-3);
        let next = 36_000 - EDIT_AT;
        let later = [&spans[1][..], &spans[2][..]].concat();
        assert_eq!(peak(&later[..next]), 0.0);
        assert!(peak(&later[next..]) > 1e-3);
    }
}

#[test]
fn an_edit_just_after_a_loop_seam_finishes_its_fade() {
    let (document, clip) = song(true);
    // The seam comes 32 frames before the edit, inside the 1.5 ms fade.
    let seam = EDIT_AT - 32;
    let end = seam as f64 * 2.0 / f64::from(RATE);
    let looped = |tracks: Value| {
        (document.with_manifest(json!({
            "formatVersion":39,"tracks":tracks,
            "transport":{"bpm":120,"loopOn":true,"loopStart":0.0,"loopEnd":end}
        })))
        .unwrap()
    };
    let track = json!({"type":0,"audioClips":clip});
    let before = looped(json!([track]));
    let after = looped(json!([track, {"type":1,"instrument":{"kind":0}}]));
    let played = play_through(&[&before, &before]);
    let gain = |frame: usize| played[1][frame][0].abs() / played[0][frame + 32][0].abs();
    assert!(gain(1) < 0.9 && gain(100) > 0.99, "the fade spans the edit");
    assert_same(
        &play_through(&[&before, &after])[1],
        &render_plain(&before)[EDIT_AT..2 * EDIT_AT],
        "loop fade",
    );
}

#[test]
fn an_edited_controller_lane_and_a_new_instrument_hear_the_value_at_the_playhead() {
    // render/RenderMidiAndSynth.cpp 716-727 sends a lane when its value changes, and once to an
    // instrument that was swapped in. The pedal holds the note that ends after the edit.
    let song = |kind: i32, pedal: bool, slot: bool| {
        let notes = json!([{"pitch":60,"start":0.6,"length":0.2}]);
        let mut track = json!({"type":1,"instrument":{"kind":kind}});
        if slot {
            track["sessionSlots"] = json!([{"scene":1,"lengthBeats":16.0,"notes":notes}]);
        } else {
            track["midiClips"] = json!([{"startBeat":0.0,"lengthBeats":16.0,"notes":notes}]);
        }
        if pedal {
            track["automation"] =
                json!([{"target":7,"paramIndex":64,"points":[{"beat":0.0,"value":1.0}]}]);
        }
        let song = with_tracks(json!([track]));
        let mut manifest = song.manifest().clone();
        manifest["session"] = json!({"launchQuant":0});
        song.with_manifest(manifest).unwrap()
    };
    each_case(&[false, true], |&slot| {
        for (name, old, next, held) in [
            ("no lane", (0, false), (0, false), false),
            ("added lane", (0, false), (0, true), true),
            ("replaced instrument", (5, true), (0, true), true),
        ] {
            let [old, next] = [old, next].map(|(kind, pedal)| song(kind, pedal, slot));
            let ending = peak(&launched(&[&old, &next]).pop().unwrap()[AFTER - BLOCK..]);
            assert_eq!(ending > 1e-3, held, "{name}, slot {slot}: {ending}");
        }
    });
}

/// A `testId` names the devices that an edit takes into a rack or out of one.
fn rack_of(kind: RackKind, instrument: Option<i32>, midi: &[i32], effects: &[i32]) -> RackState {
    let child = |&kind: &i32| Child {
        kind,
        ..Child::default()
    };
    let mut rack = RackState::empty(kind);
    rack.chains.push(Chain {
        instrument: instrument.map_or_else(Child::default, |kind| child(&kind)),
        midi: midi.iter().map(child).collect(),
        effects: effects.iter().map(child).collect(),
        ..Chain::default()
    });
    rack
}

#[test]
fn grouping_and_ungrouping_devices_leaves_them_sounding() {
    // devices/EngineRackGrouping.cpp 360-440 moves the running devices into the rack and out.
    let flat = |midi: &[i32], effects: &[i32]| {
        let mut track = held(json!({"kind":0,"testId":1}));
        let mut id = 10;
        for (key, field, kinds) in [
            ("midiEffects", "kind", midi),
            ("devices", "builtinKind", effects),
        ] {
            let mut rows = Vec::new();
            for kind in kinds {
                rows.push(json!({field:kind,"testId":id}));
                id += 1;
            }
            track[key] = json!(rows);
        }
        with_track(&ProjectDocument::new(), track)
    };
    let racked = |rack: &RackState, place: &str, before: &[Value], after: &[Value]| {
        with_rack(&ProjectDocument::new(), rack, |mut device| {
            device["testId"] = json!(90);
            if place == "instrument" {
                let mut track = held(device);
                track["devices"] = json!(after);
                return track;
            }
            if place == "midiEffects" {
                device["kind"] = json!(6);
            }
            let mut track = held(json!({"kind":0,"testId":1}));
            let rows = [before, &[device], after].concat();
            track[place] = json!(rows);
            track
        })
    };
    let effect = |kind: i32, id: u64| json!({"builtinKind":kind,"testId":id});
    let cases = [
        (
            "effects",
            flat(&[], &[3, 2, 6]),
            racked(
                &rack_of(RackKind::Audio, None, &[], &[3, 2]),
                "devices",
                &[],
                &[effect(6, 12)],
            ),
        ),
        (
            "instrument with its effects",
            flat(&[], &[3, 2]),
            racked(
                &rack_of(RackKind::Instrument, Some(0), &[], &[3]),
                "instrument",
                &[],
                &[effect(2, 11)],
            ),
        ),
        (
            "instrument with its MIDI effects",
            flat(&[1], &[3]),
            racked(
                &rack_of(RackKind::Instrument, Some(0), &[1], &[]),
                "instrument",
                &[],
                &[effect(3, 11)],
            ),
        ),
        (
            "MIDI effects",
            flat(&[1, 4], &[]),
            racked(
                &rack_of(RackKind::Midi, None, &[1], &[]),
                "midiEffects",
                &[],
                &[json!({"kind":4,"testId":11})],
            ),
        ),
    ];
    let names: Vec<_> = cases.iter().map(|case| case.0).collect();
    each_case(&names, |name| {
        let (_, flat, racked) = cases.iter().find(|case| case.0 == *name).unwrap();
        let expected = play_through(&[flat, flat, flat]);
        for (edit, songs) in [
            ("group", [flat, racked, racked]),
            ("ungroup", [racked, flat, flat]),
            ("both", [flat, racked, flat]),
        ] {
            let actual = play_through(&songs);
            for (span, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
                assert_same(actual, expected, &format!("{edit} {name}, span {span}"));
            }
        }
    });
}

/// The playhead of the first edit, in beats.
const EDIT_BEAT: f64 = EDIT_AT as f64 / 24_000.0;

/// Silent players of one note each, and a track that hears `sources` next to its own note.
fn cabled(players: &[(u64, u8, f64, f64)], sources: &[usize]) -> ProjectDocument {
    let track = |(id, pitch, start, end): (u64, u8, f64, f64)| {
        json!({"type":1,"testId":id,"instrument":{"kind":0,"testId":id},
            "midiClips":[{"startBeat":0.0,"lengthBeats":16.0,
                "notes":[{"pitch":pitch,"start":start,"length":end - start}]}]})
    };
    let mut tracks: Vec<_> = players.iter().map(|&player| track(player)).collect();
    for player in &mut tracks {
        player["volume"] = json!(0.0);
    }
    let mut receiver = track((9, 72, 0.0, 1.5));
    receiver["midiFromTracks"] = json!(sources);
    tracks.push(receiver);
    with_tracks(json!(tracks))
}

#[test]
fn an_edit_of_the_cables_moves_only_the_notes_of_the_cable() {
    // render/RenderMidiAndSynth.cpp 1035-1056 lifts what a source that is gone still holds, and
    // 1085-1121 sends what a new source holds at the start of the block.
    let (low, high) = ((1, 60, 0.0, 1.0), (2, 67, 0.0, 1.0));
    let until_edit = |(id, pitch, start, _)| (id, pitch, start, EDIT_BEAT);
    let from_edit = |(id, pitch, _, end)| (id, pitch, EDIT_BEAT, end);
    let both = cabled(&[low, high], &[0, 1]);
    let none = cabled(&[low, high], &[]);
    let one = cabled(&[low, high], &[1]);
    let cases = [
        ("nothing", &both, both.clone(), both.clone()),
        (
            "reorder",
            &both,
            cabled(&[low, high], &[1, 0]),
            both.clone(),
        ),
        (
            "cut one",
            &both,
            one.clone(),
            cabled(&[until_edit(low), high], &[0, 1]),
        ),
        (
            "cut the last",
            &both,
            none.clone(),
            cabled(&[until_edit(low), until_edit(high)], &[0, 1]),
        ),
        (
            "connect the first",
            &none,
            one.clone(),
            cabled(&[low, from_edit(high)], &[1]),
        ),
        (
            "connect another",
            &one,
            both.clone(),
            cabled(&[from_edit(low), high], &[0, 1]),
        ),
        (
            "delete a source",
            &both,
            cabled(&[high], &[0]),
            cabled(&[until_edit(low), high], &[0, 1]),
        ),
        (
            "move a source",
            &both,
            cabled(&[high, low], &[0, 1]),
            both.clone(),
        ),
        (
            "add a track before them",
            &both,
            cabled(&[(3, 40, 8.0, 9.0), low, high], &[1, 2]),
            both.clone(),
        ),
    ];
    let names: Vec<_> = cases.iter().map(|case| case.0).collect();
    each_case(&names, |name| {
        let (_, old, next, reference) = cases.iter().find(|case| case.0 == *name).unwrap();
        let expected = play_through(&[reference, reference]);
        let actual = play_through(&[old, next]);
        for (span, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            assert_same(actual, expected, &format!("{name}, span {span}"));
        }
        assert_eq!(
            peak(&actual[2][AFTER - BLOCK..]),
            0.0,
            "{name}: a note hangs"
        );
    });
}

#[test]
fn a_cut_cable_lifts_its_pedal() {
    // The merge drops the controls of a source with its notes (RenderMidiAndSynth.cpp 1035-1056).
    let song = |sources: &[usize]| {
        let song = cabled(&[(1, 60, 0.0, 0.2)], sources);
        let mut manifest = song.manifest().clone();
        manifest["tracks"][0]["automation"] =
            json!([{"target":7,"paramIndex":64,"points":[{"beat":0.0,"value":1.0}]}]);
        song.with_manifest(manifest).unwrap()
    };
    let (connected, cut) = (song(&[0]), song(&[]));
    for (next, sounds) in [(&connected, true), (&cut, false)] {
        let ending = peak(&play_through(&[&connected, next])[2][AFTER - BLOCK..]);
        assert_eq!(ending > 1e-3, sounds, "{ending}");
    }
}

#[test]
fn an_edit_at_the_loop_seam_keeps_the_releases_of_the_old_pass() {
    let looped = |tracks: Value| {
        let song = with_tracks(tracks);
        let mut manifest = song.manifest().clone();
        manifest["session"] = json!({"launchQuant":0});
        for (key, value) in [
            ("loopOn", json!(true)),
            ("loopStart", json!(0.25)),
            ("loopEnd", json!(EDIT_BEAT)),
        ] {
            manifest["transport"][key] = value;
        }
        song.with_manifest(manifest).unwrap()
    };
    let crossing = |articulation: i32, notes: bool| {
        let mut track = json!({"type":1,"instrument":{"kind":0},"midiClips":[{
            "startBeat":0.0,"lengthBeats":16.0,"notes":[]}]});
        if notes {
            track["midiClips"][0]["notes"] =
                json!([{"pitch":60,"start":0.1,"length":4.0,"articulation":articulation}]);
        }
        track["articulationMap"] = json!({"version":1,"format":"nota-articulation-map",
            "articulations":[{"id":1,"actions":[{"kind":"keyswitch","data1":24,"data2":90}]}]});
        track
    };
    // The arrangement runs on beside a slot that is launched during playback.
    let play = |[old, next]: [&ProjectDocument; 2]| {
        let (mut control, mut audio) = connect(Renderer::prepare(old, RATE).unwrap(), FIRST);
        control.play();
        let mut pcm = render(&mut audio, BLOCK);
        super::edit_continuity::launch(&mut control, old);
        pcm.extend(render(&mut audio, EDIT_AT - BLOCK));
        assert_eq!(
            control.snapshot().position,
            6_000,
            "the loop has just wrapped"
        );
        let renderer = Renderer::prepare(next, RATE).unwrap();
        (control.publish_edit(revision(1), renderer, map(old, next))).unwrap();
        pcm.extend(render(&mut audio, AFTER));
        pcm
    };
    let other = json!({"type":1,"instrument":{"kind":0}});
    let slot = json!({"type":1,"volume":0.0,"instrument":{"kind":0},"sessionSlots":[
        {"scene":1,"lengthBeats":4.0,"notes":[{"pitch":48,"length":4.0}]}]});
    each_case(
        &[(0, false), (1, false), (0, true), (1, true)],
        |&(articulation, session)| {
            let song = |notes, extra: bool| {
                let mut tracks = vec![crossing(articulation, notes)];
                tracks.extend(session.then(|| slot.clone()));
                tracks.extend(extra.then(|| other.clone()));
                looped(json!(tracks))
            };
            let name = format!("articulation {articulation}, session {session}");
            let before = song(true, false);
            let expected = play([&before, &before]);
            let actual = play([&before, &song(true, true)]);
            assert_same(&actual, &expected, &name);
            let deleted = play([&before, &song(false, false)]);
            assert_eq!(
                peak(&deleted[deleted.len() - BLOCK..]),
                0.0,
                "{name}: a note hangs"
            );
        },
    );
}

#[test]
fn a_live_key_follows_its_track_to_another_place() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    let player = |id: u64| json!({"type":1,"testId":id,"instrument":{"kind":0,"testId":id}});
    let before = with_tracks(json!([player(1), player(2)]));
    let after = with_tracks(json!([player(3), player(2), player(1)]));
    let key = |track, velocity| {
        LiveMidiEvent::new(MidiWireEvent {
            track,
            channel: 0,
            role: 0,
            frame_offset: 0,
            kind: LiveMidiKind::NoteOn {
                note_id: u64::MAX,
                pitch: 60,
                velocity,
            },
        })
    };
    let edited = revision(1);
    let play = |edit: bool, released_before_edit: bool| {
        let (mut control, mut audio) = connect(Renderer::prepare(&before, RATE).unwrap(), FIRST);
        control.play();
        control.enqueue_live_midi(FIRST, &[key(0, 0.8)]).unwrap();
        let mut pcm = render(&mut audio, EDIT_AT);
        if released_before_edit {
            // Still in the queue when the next graph starts.
            control.enqueue_live_midi(FIRST, &[key(0, 0.0)]).unwrap();
        }
        if edit {
            let next = Renderer::prepare(&after, RATE).unwrap();
            (control.publish_edit(edited, next, map(&before, &after))).unwrap();
        }
        pcm.extend(render(&mut audio, BLOCK));
        if edit {
            let held = if released_before_edit { 0 } else { 1 << 60 };
            assert_eq!(control.pressed_pitches(edited, 2), held);
            assert_eq!(control.pressed_pitches(edited, 0), 0);
        }
        if !released_before_edit {
            let (stamp, track) = if edit { (edited, 2) } else { (FIRST, 0) };
            (control.enqueue_live_midi(stamp, &[key(track, 0.0)])).unwrap();
        }
        pcm.extend(render(&mut audio, AFTER));
        assert_eq!(control.live_midi_stats().stale_batches, 0);
        pcm
    };
    for released_before_edit in [false, true] {
        let actual = play(true, released_before_edit);
        assert_same(&actual, &play(false, released_before_edit), "live key");
        assert_eq!(peak(&actual[actual.len() - BLOCK..]), 0.0, "the key hangs");
    }
}

#[test]
fn a_scene_signature_lasts_until_the_song_gets_another_one() {
    // A scene and a hand edit set the same field, and the last one counts
    // (session/EngineSessionScenes.cpp 379 and core/EngineTransport.cpp 184).
    let song = |numerator: u8, volume: f64| {
        let notes = json!([{"pitch":60,"length":16.0}]);
        let manifest = json!({
            "formatVersion":39,"sceneCount":1,
            "transport":{"bpm":120,"timeSigNumerator":numerator,"timeSigDenominator":4},
            "session":{"launchQuant":0.0,"scenes":[{"index":0,"sigNum":7,"sigDen":8}]},
            "tracks":[{"type":1,"volume":volume,"instrument":{"kind":0},
                "sessionSlots":[{"scene":0,"lengthBeats":16.0,"notes":notes}]}]
        });
        ProjectDocument::new().with_manifest(manifest).unwrap()
    };
    let songs = [song(4, 1.0), song(4, 0.5), song(5, 0.5), song(4, 0.5)];
    let (mut control, mut audio) = connect(Renderer::prepare(&songs[0], RATE).unwrap(), FIRST);
    control.play();
    control.queue_scene(FIRST, 0).unwrap();
    render(&mut audio, 8 * BLOCK);
    let heard = |control: &ndms_realtime::Control| {
        let meter = control.snapshot().session_meter?;
        Some((meter.numerator, meter.denominator))
    };
    assert_eq!(heard(&control), Some((7, 8)));
    for (index, expected) in [(1, Some((7, 8))), (2, None), (3, None)] {
        let next = Renderer::prepare(&songs[index], RATE).unwrap();
        let map = map(&songs[index - 1], &songs[index]);
        control
            .publish_edit(revision(index as u64), next, map)
            .unwrap();
        let pcm = render(&mut audio, 8 * BLOCK);
        assert_eq!(heard(&control), expected, "edit {index}");
        assert!(peak(&pcm) > 1e-3, "the slot plays on");
        control.reclaim();
    }
}

/// Deleting an effect's automation lane restores the authored control value while keeping the
/// effect's running DSP state (and an unrelated edit does not disturb a still-active lane).
#[test]
fn removing_an_effect_automation_lane_restores_its_authored_value_without_resetting_state() {
    // Delay (builtinKind 3): param 6 = Feedback, param 12 = Dry/Wet.
    // While the lane holds Dry/Wet at 0.0 during the note, the delay line still records the
    // dry signal. Removing the lane restores Dry/Wet to 1.0 so the recorded echo rings out.
    let delay_params = [
        1.0,
        0.35,
        0.35,
        0.2857143,
        0.2857143,
        0.0,
        0.85,
        0.0,
        0.0,
        0.3,
        0.15,
        0.0,
        1.0,
        0.5,
        std::f64::consts::FRAC_1_SQRT_2,
    ];
    let delay = || json!({"builtinKind":3,"params":delay_params});
    let short_note = || {
        let mut track = held(json!({"kind":0}));
        // Ends at 0.25 beats (6,000 frames) so the synth release finishes before EDIT_AT (51,200).
        track["midiClips"][0]["notes"] = json!([{"pitch":60,"start":0.0,"length":0.25}]);
        track
    };

    // 1. Top-level insert effect
    let song_insert = |lane: Option<Value>, extra_track: bool| {
        let mut track = short_note();
        track["devices"] = json!([delay()]);
        if let Some(lane) = lane {
            track["automation"] = json!([lane]);
        }
        let mut tracks = vec![track];
        if extra_track {
            tracks.push(json!({"type":1,"instrument":{"kind":0}}));
        }
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks}))
            .unwrap()
    };
    let lane =
        json!({"target":2,"deviceIndex":0,"paramIndex":12,"points":[{"beat":0.0,"value":0.0}]});
    let automated = song_insert(Some(lane.clone()), false);
    let restored = song_insert(None, false);
    let unrelated = song_insert(Some(lane), true);

    // An unedited song with Dry/Wet=0 is silent once the note and its synth release end.
    let mut still_muted = Renderer::prepare(&automated, RATE).unwrap();
    let muted_all = still_muted.render(EDIT_AT + AFTER, BLOCK).unwrap().frames;
    assert!(peak(&muted_all[..30_000]) > 1e-3, "dry signal during note");
    assert!(
        peak(&muted_all[EDIT_AT..]) < 1e-4,
        "dry note should already have ended before EDIT_AT"
    );

    // After removing the lane, the wet echo from the note played before the edit must be heard
    // (proving both that Dry/Wet returned to 1.0 AND that the delay line was not reset).
    let (mut control, mut audio) = connect(Renderer::prepare(&automated, RATE).unwrap(), FIRST);
    control.play();
    render(&mut audio, EDIT_AT);
    control
        .publish_edit(
            revision(1),
            Renderer::prepare(&restored, RATE).unwrap(),
            map(&automated, &restored),
        )
        .unwrap();
    let after = render(&mut audio, AFTER);
    assert!(
        peak(&after) > 1e-3,
        "delay echo must ring out after removing the Dry/Wet=0 automation lane"
    );

    // Editing an unrelated track while the lane is STILL present must be bit-identical.
    let (mut control, mut audio) = connect(Renderer::prepare(&automated, RATE).unwrap(), FIRST);
    control.play();
    let mut actual = render(&mut audio, EDIT_AT);
    control
        .publish_edit(
            revision(1),
            Renderer::prepare(&unrelated, RATE).unwrap(),
            map(&automated, &unrelated),
        )
        .unwrap();
    actual.extend(render(&mut audio, AFTER));
    assert_same(
        &actual,
        &muted_all,
        "unrelated edit with active effect lane",
    );

    // 2. AudioRack child effect
    let song_rack = |with_lane: bool| {
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains.push(Chain {
            effects: vec![Child {
                kind: 3,
                params: delay_params.iter().map(|&v| v as f32).collect(),
                ..Child::default()
            }],
            ..Chain::default()
        });
        let doc = ProjectDocument::new();
        let (doc, state) = doc.with_plugin_state(&rack.encode().unwrap()).unwrap();
        let mut track = short_note();
        track["devices"] = json!([{"builtinKind":5,"state":state}]);
        if with_lane {
            track["automation"] = json!([{
                "target":2,"deviceIndex":0,"chain":0,"slot":0,"paramIndex":12,
                "points":[{"beat":0.0,"value":0.0}]
            }]);
        }
        doc.with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[track]}))
            .unwrap()
    };
    let rack_auto = song_rack(true);
    let rack_restored = song_rack(false);
    let (mut control, mut audio) = connect(Renderer::prepare(&rack_auto, RATE).unwrap(), FIRST);
    control.play();
    render(&mut audio, EDIT_AT);
    control
        .publish_edit(
            revision(1),
            Renderer::prepare(&rack_restored, RATE).unwrap(),
            map(&rack_auto, &rack_restored),
        )
        .unwrap();
    let rack_after = render(&mut audio, AFTER);
    assert!(
        peak(&rack_after) > 1e-3,
        "rack child delay echo must ring out after removing its automation lane"
    );
}
