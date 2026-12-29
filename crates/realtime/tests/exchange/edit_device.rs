// SPDX-License-Identifier: AGPL-3.0-only

//! What happens to the edited device itself, on a track and in a rack.
//!
//! Nota sets a control on the running device (devices/EngineDeviceParams.cpp 116,
//! `deviceSetParam`). A rack edit forks the rack and shares its devices
//! (modules/devices/src/racks/RackCore.cpp 125-171, `forkFrom`).

use ndms_engine::{GraphIdentity, GraphMap, StripIds};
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

/// A device without a `testId` keeps its place in the edit, so the place is its ID.
fn map(old: &ProjectDocument, next: &ProjectDocument) -> GraphMap {
    let strips = |document: &ProjectDocument| -> Vec<StripIds> {
        let tracks = document.manifest()["tracks"].as_array().unwrap();
        let known = |row: &Value, place| row["testId"].as_u64().unwrap_or(place as u64);
        let rows = |rows: &Value| {
            let rows = rows.as_array().into_iter().flatten().enumerate();
            rows.map(|(place, row)| known(row, place)).collect()
        };
        (tracks.iter().enumerate())
            .map(|(id, track)| StripIds {
                id: id as u64,
                instrument: known(&track["instrument"], id),
                midi: rows(&track["midiEffects"]),
                effects: rows(&track["devices"]),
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
