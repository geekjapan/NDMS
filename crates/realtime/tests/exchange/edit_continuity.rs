// SPDX-License-Identifier: AGPL-3.0-only

//! What keeps sounding while a graph is replaced.
//!
//! Nota edits clone the edited `Track` shell and share every state object, so nothing
//! else stops (core/EngineLifecycle.cpp, `cloneTrack` 166-219). Undo and Redo publish the
//! restored tracks with the same objects (core/EngineHistory.cpp 88-125).

use std::hash::{Hash, Hasher};

use ndms_engine::{GraphIdentity, GraphMap, StripIds};
use ndms_project::PreparedAudio;
use ndms_racks::{Chain, Child, RackKind, RackState};
use serde_json::Value;

use super::*;

const BLOCK: usize = 128;
/// The edit lands in the middle of every held note, on a callback boundary.
pub(super) const EDIT_AT: usize = 400 * BLOCK;
const AFTER: usize = 400 * BLOCK;

/// One synthetic song. `source.wav` stands for the shared audio file.
pub(super) struct Song {
    base: ProjectDocument,
    sample: String,
    drum: String,
    instrument_rack: String,
    midi_rack: String,
    audio_rack: String,
}

impl Song {
    pub(super) fn new() -> Self {
        let mut pcm = silent().render(262_144, 128).unwrap();
        for (i, frame) in pcm.frames.iter_mut().enumerate() {
            let burst = f32::from(u8::from(i % 8_000 < 4_000));
            *frame = [
                burst * ((i * 17 % 73) as f32 - 36.0) / 128.0,
                burst * ((i * 13 % 51) as f32 - 25.0) / 128.0,
            ];
        }
        let asset = PreparedAudio::stage(pcm.into(), 2).unwrap();
        let sample = asset.path().to_str().unwrap().to_owned();
        let base = ProjectDocument::new()
            .with_prepared_audio_asset(asset)
            .unwrap();
        let effect = |kind| Child {
            kind,
            ..Child::default()
        };
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            trigger: 60,
            instrument: effect(0),
            effects: vec![effect(3)],
            ..Chain::default()
        });
        let mut instrument_rack = RackState::empty(RackKind::Instrument);
        instrument_rack.chains = vec![
            Chain {
                instrument: effect(0),
                effects: vec![effect(2)],
                ..Chain::default()
            };
            2
        ];
        let mut audio_rack = RackState::empty(RackKind::Audio);
        audio_rack.chains = vec![
            Chain {
                effects: vec![effect(3), effect(25)],
                ..Chain::default()
            };
            2
        ];
        let (base, drum) = base.with_plugin_state(&drum.encode().unwrap()).unwrap();
        let (base, instrument_rack) = base
            .with_plugin_state(&instrument_rack.encode().unwrap())
            .unwrap();
        let mut midi_rack = RackState::empty(RackKind::Midi);
        midi_rack.chains = vec![Chain {
            midi: vec![effect(0)],
            ..Chain::default()
        }];
        let (base, midi_rack) = base
            .with_plugin_state(&midi_rack.encode().unwrap())
            .unwrap();
        let (base, audio_rack) = base
            .with_plugin_state(&audio_rack.encode().unwrap())
            .unwrap();
        Self {
            base,
            sample,
            drum,
            instrument_rack,
            midi_rack,
            audio_rack,
        }
    }

    fn audio(&self, name: &str) -> Value {
        json!({"type":0,"name":name,"volume":0.8,
            "audioClips":[{"sample":self.sample,"startBeat":0.0}]})
    }

    /// The track whose edits are measured. It is silent, so the mix holds only the others.
    fn edited(&self) -> Vec<Value> {
        vec![
            json!({"type":1,"name":"edited","volume":0.0,"instrument":{"kind":0},
            "midiEffects":[{"kind":4}],
            "devices":[{"builtinKind":4},{"builtinKind":0}],
            "midiClips":[
                {"startBeat":0.0,"lengthBeats":2.0,"notes":[{"pitch":48,"length":1.0}]},
                {"startBeat":2.0,"lengthBeats":8.0,"notes":[{"pitch":50,"length":6.0}]}
            ]}),
            json!({"type":0,"name":"edited audio","volume":0.0,
                "audioClips":[{"sample":self.sample,"startBeat":0.0}]}),
        ]
    }

    fn document(&self, unrelated: &[Value], master: Value) -> ProjectDocument {
        let mut tracks = self.edited();
        tracks.extend_from_slice(unrelated);
        self.base
            .with_manifest(json!({
                "formatVersion":39,"sceneCount":2,"transport":{"bpm":120},
                "session":{"launchQuant":0},
                "tracks":tracks,"master":master
            }))
            .unwrap()
    }

    /// Every state that must outlive an unrelated edit, each on a song of its own.
    pub(super) fn states(&self) -> Vec<(&'static str, ProjectDocument)> {
        let held = |name: &str| {
            json!({"type":1,"name":name,"volume":0.5,"instrument":{"kind":0},
                "midiClips":[{"startBeat":0.0,"lengthBeats":16.0,
                    "notes":[
                        {"pitch":60,"length":16.0},
                        // It ends after the edit, and another one starts.
                        {"pitch":67,"length":3.0},
                        {"pitch":70,"start":3.5,"length":4.0}]}]})
        };
        let with = |mut track: Value, key: &str, value: Value| {
            track[key] = value;
            track
        };
        let audio = |devices: Value| with(self.audio("other audio"), "devices", devices);
        let chord = |effect: Value| with(held("midi effect"), "midiEffects", json!([effect]));
        let rack = |kind: i32, state: &str| {
            with(
                held("rack"),
                "instrument",
                json!({"kind":kind,"state":state}),
            )
        };
        let plain = json!({});
        vec![
            ("voices", self.document(&[held("voices")], plain.clone())),
            (
                "drum rack voices",
                self.document(&[rack(4, &self.drum)], plain.clone()),
            ),
            (
                "instrument rack voices",
                self.document(&[rack(3, &self.instrument_rack)], plain.clone()),
            ),
            (
                "arpeggiator",
                self.document(&[chord(json!({"kind":0}))], plain.clone()),
            ),
            (
                "MIDI rack",
                self.document(
                    &[with(
                        held("MIDI rack"),
                        "midiEffects",
                        json!([{"kind":5},{"kind":6,"state":self.midi_rack},{"kind":3}]),
                    )],
                    plain.clone(),
                ),
            ),
            (
                "reverb and delay",
                self.document(
                    &[audio(json!([{"builtinKind":2},{"builtinKind":3}]))],
                    plain.clone(),
                ),
            ),
            (
                "effect LFO phase",
                self.document(
                    &[audio(json!([{"builtinKind":25},{"builtinKind":24}]))],
                    plain.clone(),
                ),
            ),
            (
                "compressor envelope",
                self.document(&[audio(json!([{"builtinKind":1}]))], plain.clone()),
            ),
            ("keyed compressors", {
                // Each one hears the other track, so both keys carry the block before. The
                // explicit main output puts the limiter's delay on the key (as in Nota,
                // switching flat->routed rebuilds every delay line).
                let keyed = |source: usize| {
                    json!({"builtinKind":1,"sidechainSource":self.edited().len() + source,
                        "params":[-35.0, 8.0, 0.1, 80.0, 0.0, 0.0, 100.0, 1.0]})
                };
                let first = with(
                    audio(json!([{"builtinKind":14}, keyed(1)])),
                    "mainOutput",
                    json!(-2),
                );
                let second = with(held("second"), "devices", json!([keyed(0)]));
                self.document(&[first, second], plain.clone())
            }),
            (
                "audio rack",
                self.document(
                    &[audio(json!([{"builtinKind":5,"state":self.audio_rack}]))],
                    plain.clone(),
                ),
            ),
            (
                "compensation delay",
                self.document(
                    &[self.audio("delayed"), audio(json!([{"builtinKind":14}]))],
                    plain.clone(),
                ),
            ),
            (
                "return reverb",
                self.document(
                    &[
                        with(self.audio("sender"), "sends", json!([0.5])),
                        json!({"type":2,"name":"return","returnIndex":0,
                            "devices":[{"builtinKind":2}]}),
                    ],
                    plain.clone(),
                ),
            ),
            (
                "Master insert",
                self.document(
                    &[self.audio("to master")],
                    json!({"devices":[{"builtinKind":2}]}),
                ),
            ),
            (
                "envelope modulator",
                self.document(
                    &[with(
                        with(
                            audio(json!([{"builtinKind":4}])),
                            "modulators",
                            json!([{"id":3,"kind":1,"attack":40.0,"release":900.0}]),
                        ),
                        "cvLinks",
                        json!([{"source":3,"targetTrack":-1,"device":0,"param":0,
                            "sourceChain":null,"sourceSlot":null,
                            "targetChain":null,"targetSlot":null}]),
                    )],
                    plain.clone(),
                ),
            ),
            (
                "articulated voices",
                self.document(
                    &[
                        held("voices"),
                        with(
                            with(
                                held("articulated"),
                                "articulationMap",
                                json!({"format":"nota-articulation-map","version":1,
                                    "articulations":[{"id":1,"trigger":"momentary","actions":[
                                        {"kind":"keyswitch","data1":24,"data2":1}]}]}),
                            ),
                            "midiClips",
                            json!([{"startBeat":0.0,"lengthBeats":16.0,"notes":[
                                {"pitch":64,"length":16.0,"articulation":1}]}]),
                        ),
                    ],
                    plain.clone(),
                ),
            ),
            ("metronome click", {
                let song = self.document(&[], plain.clone());
                let mut manifest = song.manifest().clone();
                // The third beat starts 100 frames before the edit.
                let bpm = 2.0 * 60.0 * f64::from(RATE) / (EDIT_AT - 100) as f64;
                manifest["transport"] = json!({"bpm":bpm,"metronomeOn":true});
                song.with_manifest(manifest).unwrap()
            }),
            ("Session slots", self.document(&self.slots(), plain)),
        ]
    }

    /// Tracks that `launch` plays from the second scene.
    fn slots(&self) -> [Value; 2] {
        let notes = json!([{"pitch":60,"length":7.0},{"pitch":67,"length":3.0}]);
        [
            json!({"type":1,"name":"MIDI slot","volume":0.5,"instrument":{"kind":0},
                "midiEffects":[{"kind":0}],"devices":[{"builtinKind":3}],
                "sessionSlots":[{"scene":1,"lengthBeats":8.0,"notes":notes}]}),
            json!({"type":0,"name":"audio slot","volume":0.5,"sessionSlots":[{"scene":1,
                "lengthBeats":3.0,"audio":{"sample":self.sample,"startBeat":0.0}}]}),
        ]
    }

    /// Edits of the silent track and of the track list, as the project stores them.
    fn edits(&self) -> Vec<(&'static str, Edit)> {
        let sample = self.sample.clone();
        let added = json!({"type":1,"name":"added","volume":0.0,"instrument":{"kind":0},
            "midiClips":[{"startBeat":0.0,"lengthBeats":8.0,"notes":[{"pitch":40,"length":8.0}]}]});
        let last = added.clone();
        let mut edits: Vec<(&'static str, Edit)> = vec![
            ("nothing (Undo of a rename)", Box::new(|_| {})),
            (
                "add a track first",
                Box::new(move |tracks| tracks.insert(0, added.clone())),
            ),
            (
                "add a track last",
                Box::new(move |tracks| tracks.push(last.clone())),
            ),
            (
                "delete the track",
                Box::new(|tracks| {
                    tracks.remove(0);
                }),
            ),
            (
                "duplicate the track",
                Box::new(|tracks| {
                    let mut copy = tracks[0].clone();
                    copy["name"] = json!("copy");
                    tracks.insert(1, copy);
                }),
            ),
            (
                "move the track last",
                Box::new(|tracks| {
                    let track = tracks.remove(0);
                    tracks.push(track);
                }),
            ),
            (
                "group the track",
                Box::new(|tracks| {
                    tracks.push(json!({"type":3,"name":"group","volume":1.0}));
                    tracks[0]["groupId"] = json!(tracks.len() - 1);
                }),
            ),
        ];
        let mut on_track = |name, edit: fn(&mut Value)| {
            edits.push((name, Box::new(move |tracks| edit(&mut tracks[0]))));
        };
        on_track("replace the instrument", |t| {
            t["instrument"] = json!({"kind":2})
        });
        on_track("bypass the instrument", |t| {
            t["instrument"]["bypassed"] = json!(true)
        });
        on_track("add an effect", |t| {
            t["devices"]
                .as_array_mut()
                .unwrap()
                .push(json!({"builtinKind":3}))
        });
        on_track("delete an effect", |t| {
            t["devices"].as_array_mut().unwrap().remove(0);
        });
        on_track("replace an effect", |t| {
            t["devices"][0] = json!({"builtinKind":3})
        });
        on_track("reorder effects", |t| {
            t["devices"].as_array_mut().unwrap().swap(0, 1)
        });
        on_track("bypass an effect", |t| {
            t["devices"][0]["bypassed"] = json!(true)
        });
        on_track("effect parameter", |t| {
            t["devices"][0]["params"] = json!([-6.0])
        });
        on_track("add a MIDI effect", |t| {
            t["midiEffects"]
                .as_array_mut()
                .unwrap()
                .push(json!({"kind":0}))
        });
        on_track("MIDI effect parameter", |t| {
            t["midiEffects"][0]["params"] = json!([30.0])
        });
        on_track("delete a MIDI effect", |t| t["midiEffects"] = json!([]));
        on_track("add a modulator", |t| {
            t["modulators"] = json!([{"id":9,"kind":1}])
        });
        on_track("bypass a MIDI effect", |t| {
            t["midiEffects"][0]["bypassed"] = json!(true)
        });
        on_track("add a clip", |t| {
            t["midiClips"].as_array_mut().unwrap().insert(
                0,
                json!({"startBeat":12.0,"lengthBeats":1.0,"notes":[{"pitch":47,"length":1.0}]}),
            )
        });
        on_track("move a clip", |t| {
            t["midiClips"][1]["startBeat"] = json!(3.0)
        });
        on_track("delete a clip", |t| {
            t["midiClips"].as_array_mut().unwrap().remove(1);
        });
        on_track("split a clip", |t| {
            t["midiClips"][1]["lengthBeats"] = json!(1.0);
            t["midiClips"][1]["notes"][0]["length"] = json!(1.0);
            t["midiClips"].as_array_mut().unwrap().push(
                json!({"startBeat":3.0,"lengthBeats":7.0,"notes":[{"pitch":50,"length":5.0}]}),
            );
        });
        on_track("clip length", |t| {
            t["midiClips"][1]["lengthBeats"] = json!(5.0)
        });
        on_track("edit a note", |t| {
            t["midiClips"][1]["notes"][0]["pitch"] = json!(53)
        });
        on_track("volume automation", |t| {
            t["automation"] = json!([{"kind":0,"points":[{"beat":0.0,"value":0.0}]}])
        });
        on_track("effect automation", |t| {
            t["automation"] = json!([{"target":2,"deviceIndex":0,"paramIndex":0,
                "points":[{"beat":0.0,"value":0.25},{"beat":8.0,"value":0.5}]}])
        });
        on_track("volume and pan", |t| t["pan"] = json!(0.5));
        on_track("mute", |t| t["mute"] = json!(true));
        on_track("main output", |t| t["mainOutput"] = json!(-1));
        let mut on_audio = |name, edit: Box<dyn Fn(&mut Value)>| {
            edits.push((name, Box::new(move |tracks| edit(&mut tracks[1]))));
        };
        on_audio(
            "warp an audio clip",
            Box::new(|t| {
                t["audioClips"][0]["warpEnabled"] = json!(1);
                t["audioClips"][0]["warpBeats"] = json!(12.0);
            }),
        );
        on_audio(
            "split an audio clip",
            Box::new(|t| {
                let clips = t["audioClips"].as_array_mut().unwrap();
                clips.push(clips[0].clone());
                clips[0]["lengthFrames"] = json!(48_000);
                clips[1]["startBeat"] = json!(2.0);
                clips[1]["sourceOffsetFrames"] = json!(48_000);
            }),
        );
        on_audio(
            "add an audio clip",
            Box::new(move |t| {
                t["audioClips"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"sample":sample,"startBeat":14.0}))
            }),
        );
        for (name, key, value) in [
            ("move an audio clip", "startBeat", json!(1.5)),
            ("audio clip length", "lengthFrames", json!(120_000)),
            ("audio clip gain", "gain", json!(0.5)),
            ("audio clip fade", "fadeInBeats", json!(3.0)),
        ] {
            on_audio(
                name,
                Box::new(move |t| t["audioClips"][0][key] = value.clone()),
            );
        }
        edits
    }
}

type Edit = Box<dyn Fn(&mut Vec<Value>)>;

fn edited(document: &ProjectDocument, edit: &Edit) -> ProjectDocument {
    let mut manifest = document.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    let order = names(tracks);
    let groups: Vec<_> = tracks.iter().map(|t| t["groupId"].as_i64()).collect();
    assert!(groups.iter().all(Option::is_none), "{order:?}");
    edit(tracks);
    // A key names its source by the place in the song.
    let moved = names(tracks);
    let devices = tracks
        .iter_mut()
        .filter_map(|t| t.get_mut("devices").and_then(Value::as_array_mut));
    for device in devices.flatten() {
        if let Some(source) = device["sidechainSource"].as_u64() {
            let name = &order[source as usize];
            device["sidechainSource"] = json!(moved.iter().position(|n| n == name).unwrap());
        }
    }
    document.with_manifest(manifest).unwrap()
}

fn names(tracks: &[Value]) -> Vec<String> {
    tracks
        .iter()
        .map(|track| track["name"].as_str().unwrap().to_owned())
        .collect()
}

pub(super) struct Ids {
    tracks: Vec<StripIds>,
    master: Vec<u64>,
}

impl Ids {
    pub(super) fn of<'a>(&'a self, document: &'a ProjectDocument) -> GraphIdentity<'a> {
        GraphIdentity {
            document,
            tracks: &self.tracks,
            master: &self.master,
        }
    }
}

/// These songs store no IDs. A track is known by its name, and a device by its track and kind.
pub(super) fn ids(document: &ProjectDocument) -> Ids {
    let id = |parts: &[&str]| {
        let mut hash = std::hash::DefaultHasher::new();
        parts.hash(&mut hash);
        hash.finish()
    };
    let devices = |strip: &Value, name: &str, row: &str, kind: &str| -> Vec<u64> {
        let rows = strip[row].as_array().into_iter().flatten();
        rows.map(|device| id(&[name, row, &device[kind].to_string()]))
            .collect()
    };
    let manifest = document.manifest();
    Ids {
        tracks: (manifest["tracks"].as_array().unwrap().iter())
            .map(|track| {
                let name = track["name"].as_str().unwrap();
                StripIds {
                    id: id(&[name]),
                    instrument: id(&[name, &track["instrument"]["kind"].to_string()]),
                    midi: devices(track, name, "midiEffects", "kind"),
                    effects: devices(track, name, "devices", "builtinKind"),
                }
            })
            .collect(),
        master: devices(&manifest["master"], "Master", "devices", "builtinKind"),
    }
}

pub(super) fn render(audio: &mut ndms_realtime::AudioEndpoint, frames: usize) -> Vec<[f32; 2]> {
    let mut pcm = vec![[0.0; 2]; frames];
    for block in pcm.chunks_mut(BLOCK) {
        audio.process(block);
    }
    pcm
}

/// Queue every slot of the second scene.
pub(super) fn launch(control: &mut ndms_realtime::Control, document: &ProjectDocument) {
    let tracks = document.manifest()["tracks"].as_array().unwrap();
    for (track, row) in tracks.iter().enumerate() {
        if !row["sessionSlots"].is_null() {
            control.queue_slot(FIRST, track, 1).unwrap();
        }
    }
}

pub(super) fn first_difference(actual: &[[f32; 2]], expected: &[[f32; 2]]) -> Option<usize> {
    actual.iter().zip(expected).position(|(a, b)| a != b)
}

/// Both graphs of every edit play the same unrelated tracks, so the mix must not change.
fn outlives_edits_of_another_track(state: &str) {
    let song = Song::new();
    let (_, document) = (song.states().into_iter())
        .find(|(name, _)| *name == state)
        .unwrap();
    let start = || {
        let (mut control, audio) = connect(Renderer::prepare(&document, RATE).unwrap(), FIRST);
        launch(&mut control, &document);
        control.play();
        (control, audio)
    };
    let (_control, mut audio) = start();
    let before = render(&mut audio, EDIT_AT);
    let expected = render(&mut audio, AFTER);
    for pcm in [&before, &expected] {
        assert!(pcm.iter().flatten().any(|s| s.abs() > 1e-3));
    }
    let mut failures = Vec::new();
    for (name, edit) in &song.edits() {
        let next = edited(&document, edit);
        let (mut control, mut audio) = start();
        assert_eq!(
            first_difference(&render(&mut audio, EDIT_AT), &before),
            None
        );
        let (old_ids, next_ids) = (ids(&document), ids(&next));
        let map = GraphMap::new(old_ids.of(&document), next_ids.of(&next));
        control
            .publish_edit(revision(1), Renderer::prepare(&next, RATE).unwrap(), map)
            .unwrap();
        let mut actual = vec![[0.0; 2]; BLOCK];
        assert_eq!(
            memory_operations(|| audio.process(&mut actual)),
            (0, 0),
            "{state} | {name}"
        );
        actual.extend(render(&mut audio, AFTER - BLOCK));
        assert_eq!(control.snapshot().stamp, revision(1));
        // The first explicit output replaces every delay line in Nota too. Its new plan has
        // nothing to reuse (routing/EngineRouting.cpp 606-614 and 660-712).
        let settled = if (state, *name) == ("compensation delay", "main output") {
            let renderer = Renderer::prepare(&document, RATE).unwrap();
            renderer.strip_latency(NodeId::Track(3)).unwrap()
        } else {
            0
        };
        if let Some(frame) = first_difference(&actual[settled..], &expected[settled..]) {
            failures.push(format!("{state} | {name} | frame {frame}"));
        }
    }
    // A graph that takes nothing over is heard, so the song does measure this state.
    let (mut control, mut audio) = start();
    render(&mut audio, EDIT_AT);
    (control.publish(revision(1), Renderer::prepare(&document, RATE).unwrap())).unwrap();
    assert_ne!(
        first_difference(&render(&mut audio, AFTER), &expected),
        None
    );
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

macro_rules! states {
    ($($name:ident: $state:literal,)*) => {
        $(#[test]
        fn $name() {
            outlives_edits_of_another_track($state);
        })*

        #[test]
        fn every_measured_state_has_a_test() {
            let states: Vec<_> = Song::new().states().into_iter().map(|(name, _)| name).collect();
            assert_eq!(states, [$($state),*]);
        }
    };
}

states! {
    synth_voices_play_on: "voices",
    drum_rack_voices_play_on: "drum rack voices",
    instrument_rack_voices_play_on: "instrument rack voices",
    an_arpeggiator_keeps_its_step: "arpeggiator",
    a_midi_rack_and_random_notes_play_on: "MIDI rack",
    reverb_and_delay_ring_on: "reverb and delay",
    effect_lfos_keep_their_phase: "effect LFO phase",
    a_compressor_keeps_its_envelope: "compressor envelope",
    compressors_that_key_each_other_play_on: "keyed compressors",
    an_audio_rack_rings_on: "audio rack",
    compensation_delays_keep_their_audio: "compensation delay",
    a_return_reverb_rings_on: "return reverb",
    a_master_insert_rings_on: "Master insert",
    an_envelope_modulator_keeps_its_level: "envelope modulator",
    articulated_voices_play_on: "articulated voices",
    the_metronome_click_rings_out: "metronome click",
    session_slots_play_on: "Session slots",
}
