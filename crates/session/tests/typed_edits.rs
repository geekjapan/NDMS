// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationPoint, AutomationTarget, ClipAdsr, ClipKind, ClipWarp, Command, DeviceKind,
    ProjectSession, SessionError, TrackOutput, WarpMarker,
};
use serde_json::{Value, json};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ndms-session-edit-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn session(tracks: Value) -> ProjectSession {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

fn wav(path: &Path) {
    let mut frames = vec![[0.; 2]; 48_000];
    frames[0][0] = 1.;
    Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav_with_channels(path, 1)
    .unwrap();
}

#[test]
fn unchanged_instrument_value_keeps_implicit_cv_base_and_history() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                {"type":1, "instrument":{"kind":6}},
                {"type":0, "modulators":[{"id":1,"kind":0}], "cvLinks":[
                    {"source":1,"targetTrack":0,"targetKind":1,"device":-1,"param":0}
                ]}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let device = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let default = ndms_instruments::parameter_values(6, None).unwrap()[0];
    let edit = |value: f32| Command::SetDeviceParameter {
        device,
        index: 0,
        value: f64::from(value),
    };
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    assert_eq!(
        session.apply_manual(stamp, &[edit(default)]).unwrap(),
        stamp
    );
    assert!(!session.can_undo());
    assert_eq!(session.document().manifest(), &before);
    let changed = if default > 0.5 { 0.25 } else { 0.75 };
    session.apply_manual(stamp, &[edit(changed)]).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][1]["cvLinks"][0]["base"],
        json!(changed)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

/// An import past 4 GB is staged with the 64-bit sizes of RF64.
#[test]
fn f0903_rf64_audio_is_placed_saved_and_reopened() {
    let root = Scratch::new();
    let source = root.0.join("long.wav");
    wav(&source);
    let riff = fs::read(&source).unwrap();
    let data = riff.len() as u64 - 44;
    let mut bytes = b"RF64\xff\xff\xff\xffWAVEds64\x1c\0\0\0".to_vec();
    for size in [72 + data, data, 48_000] {
        bytes.extend(size.to_le_bytes());
    }
    bytes.extend([0; 4]);
    bytes.extend(&riff[12..40]);
    bytes.extend([0xff; 4]);
    bytes.extend(&riff[44..]);
    fs::write(&source, &bytes).unwrap();

    let mut session = session(json!([{"type":0}]));
    let track = session.track_id(0).unwrap();
    session
        .import_audio_named(session.stamp(), track, 1., &root.0, &source, "Long")
        .unwrap();
    let saved = root.0.join("Long.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    let clip = &reopened.manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip["lengthFrames"], 0);
    let sample = reopened
        .resolve_sample(clip["sample"].as_str().unwrap())
        .unwrap();
    let (audio, channels) = Audio::read_with_channels(&sample).unwrap();
    assert_eq!(
        (channels, audio.frames.len(), audio.frames[0][0]),
        (1, 48_000, 1.)
    );
}

#[test]
fn scoped_import_and_geometry_are_undoable() {
    let root = Scratch::new();
    let selected = root.0.join("selected.wav");
    let sibling = root.0.join("unrelated.wav");
    wav(&selected);
    wav(&sibling);
    let mut session = session(json!([{"type":0}]));
    let track = session.track_id(0).unwrap();
    let before = session.stamp();
    session
        .import_audio_named(before, track, 1., &root.0, &selected, "Impulse")
        .unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let original = &session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(original["name"], "Impulse");
    let selected = selected.canonicalize().unwrap();
    assert_eq!(
        session
            .document()
            .resolve_sample(selected.to_str().unwrap())
            .unwrap(),
        selected
    );
    assert!(
        session
            .document()
            .resolve_sample(sibling.to_str().unwrap())
            .is_err()
    );
    session.undo(session.stamp()).unwrap();
    assert!(
        session
            .document()
            .resolve_sample(selected.to_str().unwrap())
            .is_err()
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(clip));
    session
        .apply(
            session.stamp(),
            &[Command::SplitAudioClip {
                clip,
                split_frame: 24_000,
            }],
        )
        .unwrap();
    let clips = &session.document().manifest()["tracks"][0]["audioClips"];
    assert_eq!(clips[0]["joinedEdges"], 2);
    assert_eq!(clips[1]["joinedEdges"], 1);
    assert_eq!(clips[1]["startBeat"].as_f64(), Some(2.));
    assert_eq!(clips[1]["sourceOffsetFrames"].as_f64(), Some(24_000.));
    session
        .apply(
            session.stamp(),
            &[Command::SetAudioClipTrim {
                clip,
                source_offset_frames: 0.,
                length_frames: 30_000,
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["lengthFrames"],
        30_000
    );
    assert!(
        session
            .apply(
                session.stamp(),
                &[Command::SetAudioClipTrim {
                    clip,
                    source_offset_frames: 0.,
                    length_frames: 49_000
                }]
            )
            .is_err()
    );
    session
        .apply(
            session.stamp(),
            &[Command::SetAudioClipWarp {
                clip,
                warp: Some(ClipWarp {
                    beats: 2.,
                    markers: vec![
                        WarpMarker {
                            beat: 0.,
                            source_frame: 0.,
                        },
                        WarpMarker {
                            beat: 2.,
                            source_frame: 30_000.,
                        },
                    ],
                }),
            }],
        )
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["warpMode"],
        3, // Track.h:87
    );
}

/// Nota starts every clip in Complex (Track.h:87) and keeps that mode when warp first turns on.
#[test]
fn a_first_warp_keeps_the_pitch_of_imported_audio() {
    let root = Scratch::new();
    let bundle = root.0.join("tone.nota");
    fs::create_dir_all(bundle.join("samples")).unwrap();
    let tone = |frame: usize| (frame as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin();
    Audio {
        sample_rate: 48_000,
        frames: (0..48_000).map(|frame| [0.5 * tone(frame); 2]).collect(),
    }
    .write_wav(&bundle.join("samples/source.wav"))
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0, "audioClips":[
        {"sample":"samples/source.wav", "startBeat":0, "lengthFrames":48_000}
    ]}]);
    fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let marker = |beat, source_frame| WarpMarker { beat, source_frame };
    let warp = Some(ClipWarp {
        beats: 4.0,
        markers: vec![marker(0.0, 0.0), marker(4.0, 48_000.0)],
    });
    let stamp = session.stamp();
    session
        .apply(stamp, &[Command::SetAudioClipWarp { clip, warp }])
        .unwrap();
    let audio = ndms_engine::Renderer::prepare(session.document(), 48_000)
        .unwrap()
        .render(96_000, 512)
        .unwrap();
    let crossings = audio.frames[24_000..72_000]
        .windows(2)
        .filter(|pair| pair[0][0] < 0.0 && pair[1][0] >= 0.0)
        .count();
    assert!((438..=442).contains(&crossings), "{crossings} Hz");
}

#[test]
fn reversed_audio_split_respects_varispeed_source_bounds() {
    let root = Scratch::new();
    let bundle = root.0.join("reversed.nota");
    fs::create_dir_all(bundle.join("samples")).unwrap();
    wav(&bundle.join("samples/source.wav"));
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(90);
    manifest["tracks"] = json!([{"type":0, "audioClips":[{
        "sample":"samples/source.wav", "startBeat":2.0, "sourceOffsetFrames":7_999.5,
        "reversed":true, "pitchSemitones":12.0
    }]}]);
    fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();

    let before = session.stamp();
    assert!(
        session
            .apply(
                before,
                &[Command::SplitAudioClip {
                    clip,
                    split_frame: 40_001
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), before);

    session
        .apply(
            before,
            &[Command::SplitAudioClip {
                clip,
                split_frame: 12_000,
            }],
        )
        .unwrap();
    let halves = &session.document().manifest()["tracks"][0]["audioClips"];
    assert_eq!(halves[0]["sourceOffsetFrames"], 36_000.5);
    assert_eq!(halves[0]["lengthFrames"], 12_000);
    assert_eq!(halves[1]["sourceOffsetFrames"], 7_999.5);
    assert_eq!(halves[1]["lengthFrames"], 28_001);
    assert_eq!(halves[0]["reversed"], true);
    assert_eq!(halves[1]["reversed"], true);
    assert!((halves[1]["startBeat"].as_f64().unwrap() - 2.1875).abs() < 1e-9);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(clip));
    assert!(session.clip_id(track, ClipKind::Audio, 1).is_none());
}

#[test]
fn device_move_tracks_bound_parameters_and_routing() {
    let mut session = session(json!([
        {"type":0,"devices":[{"builtinKind":4,"future":{"mystery":42}},{"builtinKind":1}],
         "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":0,"value":0,"extra":77}]}],
         "nestedSidechains":[{"host":0,"chain":0,"slot":1,"source":1}],
         "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":0}]},
        {"type":0,"cvLinks":[{"targetTrack":0,"targetKind":0,"device":0}]}
    ]));
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let baseline = session.document().manifest().clone();
    let value = f64::from(ndms_effects::builtin_parameters(4).unwrap()[0].maximum);
    session
        .apply(
            session.stamp(),
            &[
                Command::MoveDevice {
                    device: id,
                    index: 1,
                },
                Command::SetDeviceParameter {
                    device: id,
                    index: 0,
                    value,
                },
                Command::SetAutomationPoint {
                    target: AutomationTarget::Device {
                        device: id,
                        param: 0,
                    },
                    beat: 1.,
                    point: Some(AutomationPoint { value, curve: 0. }),
                },
            ],
        )
        .unwrap();
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(session.device_id(track, DeviceKind::Audio, 1), Some(id));
    assert_eq!(tracks[0]["devices"][1]["future"]["mystery"], 42);
    assert_eq!(tracks[0]["automation"][0]["deviceIndex"], 1);
    assert_eq!(tracks[0]["automation"][0]["points"][0]["extra"], 77);
    assert_eq!(
        tracks[0]["automation"][0]["points"][1]["value"].as_f64(),
        Some(value)
    );
    assert_eq!(tracks[0]["nestedSidechains"][0]["host"], 1);
    assert_eq!(tracks[0]["midiEffects"][0]["ccDestDevice"], 1);
    assert_eq!(tracks[1]["cvLinks"][0]["device"], 1);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &baseline);
}

#[test]
fn native_instrument_bytes_survive_undo_redo_and_removal() {
    let mut session = session(json!([{"type":1,"instrument":{"kind":0}}]));
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let bytes = ndms_instruments::with_parameter_value(0, None, 0, 0.25).unwrap();
    session
        .set_instrument_state(session.stamp(), track, &bytes)
        .unwrap();
    let reference = session.document().manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        fs::read(session.document().resolve_bundle_file(&reference).unwrap()).unwrap(),
        bytes
    );
    session.undo(session.stamp()).unwrap();
    assert!(session.document().resolve_bundle_file(&reference).is_err());
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(id)
    );
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device: id,
                index: 0,
                value: 0.75,
            }],
        )
        .unwrap();
    let instrument = &session.document().manifest()["tracks"][0]["instrument"];
    assert_eq!(
        ndms_instruments::read_parameter_values(session.document(), instrument).unwrap()[0],
        0.75
    );
    session
        .apply(session.stamp(), &[Command::RemoveDevice { device: id }])
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["kind"],
        -2
    );
    assert_eq!(session.device_id(track, DeviceKind::Instrument, 0), None);
}

#[test]
fn manual_mix_persists_through_save_undo_and_redo_without_consuming_a_step() {
    let mut song = session(json!([{"type":0,"volume":1.0},{"type":2,"returnIndex":0}]));
    let track = song.track_id(0).unwrap();
    let send = |value| Command::SetSend {
        track,
        bus: 0,
        value,
    };
    let mute = |value| Command::SetMute { track, value };
    let mix = |song: &ProjectSession| {
        let row = &song.document().manifest()["tracks"][0];
        (
            row["volume"].as_f64().unwrap(),
            row["mute"] == true,
            row["sends"][0].as_f64(),
        )
    };
    let initial = song.stamp();
    song.apply_manual(initial, &[mute(true)]).unwrap();
    assert!(!song.can_undo());
    assert!(song.is_dirty());
    assert!(song.apply_manual(initial, &[send(0.2)]).is_err());
    song.apply_manual(song.stamp(), &[Command::SetVolume { track, value: 0.6 }])
        .unwrap();
    song.apply_manual(song.stamp(), &[mute(false)]).unwrap();
    for level in [0.3, 0.7] {
        song.apply_manual(song.stamp(), &[send(level)]).unwrap();
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Mix.nota");
    song.mark_saved_as(ndms_storage::save_as(song.document(), &path).unwrap())
        .unwrap();
    assert!(!song.is_dirty());
    song.undo(song.stamp()).unwrap();
    assert_eq!(mix(&song), (1., false, Some(0.7)));
    assert!(!song.can_undo());
    assert!(song.is_dirty());
    song.apply_manual(song.stamp(), &[mute(true)]).unwrap();
    song.apply_manual(song.stamp(), &[send(0.2)]).unwrap();
    assert!(song.can_redo());
    song.redo(song.stamp()).unwrap();
    assert_eq!(mix(&song), (0.6, true, Some(0.2)));
    assert!(song.is_dirty());
    assert_eq!(
        mix(&ProjectSession::new(ProjectDocument::open(&path).unwrap())),
        (0.6, false, Some(0.7))
    );
}

/// Playback ignores these ends (RenderRoutingPlan.cpp 112-207). Editing and saving keep them.
#[test]
fn unresolved_cv_links_survive_edits_undo_and_reopening() {
    let links = json!([
        {"source":99,"targetTrack":1,"targetKind":0,"device":0,"param":7,"base":0.25},
        {"source":1,"targetTrack":1,"targetKind":0,"device":6,"param":7,"base":0.5},
        {"source":1,"targetTrack":1,"targetKind":1,"device":-1,"param":3,"base":0.75},
        {"source":1,"targetKind":0,"device":0,"targetChain":4,"targetSlot":2,"param":999,"base":1.0}
    ]);
    let mut song = session(json!([
        {"type":0,"name":"Source","modulators":[{"id":1,"kind":0}],"cvLinks":links},
        {"type":0,"name":"Target","devices":[{"builtinKind":4}]}
    ]));
    let rename = Command::RenameTrack {
        track: song.track_id(1).unwrap(),
        name: "Renamed".into(),
    };
    song.apply(song.stamp(), &[rename]).unwrap();
    let kept = |song: &ProjectSession| song.document().manifest()["tracks"][0]["cvLinks"].clone();
    assert_eq!(kept(&song), links);
    song.undo(song.stamp()).unwrap();
    song.redo(song.stamp()).unwrap();
    assert_eq!(kept(&song), links);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("links.nota");
    ndms_storage::save_as(song.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["tracks"][0]["cvLinks"], links);
    ndms_engine::Renderer::prepare(&reopened, 48_000).unwrap();
}

#[test]
fn manual_mix_respects_batch_boundaries_and_fader_gestures() {
    let mut song = session(json!([{"type":0,"volume":1.0},{"type":2,"returnIndex":0}]));
    let track = song.track_id(0).unwrap();
    let send = |value| Command::SetSend {
        track,
        bus: 0,
        value,
    };
    let mute = |value| Command::SetMute { track, value };
    let fader = |value| Command::SetVolume { track, value };
    let original = song.document().manifest().clone();
    song.apply(song.stamp(), &[mute(true), send(0.3)]).unwrap();
    let first = song
        .apply_manual_fader(song.stamp(), &fader(0.4), None)
        .unwrap();
    song.apply_manual(song.stamp(), &[Command::SetTempo { bpm: 130. }])
        .unwrap();
    song.apply_manual(song.stamp(), &[mute(false)]).unwrap();
    song.apply_manual(song.stamp(), &[send(0.8)]).unwrap();
    song.apply_manual_fader(song.stamp(), &fader(0.6), Some(first))
        .unwrap();
    song.finish_manual_faders(|_, _| false);
    for volume in [0.6, 1.] {
        song.undo(song.stamp()).unwrap();
        let row = &song.document().manifest()["tracks"][0];
        assert_eq!(row["volume"], volume);
        assert_eq!(row["mute"], false);
        assert_eq!(row["sends"][0], 0.8);
        assert_eq!(song.document().manifest()["transport"]["bpm"], 120.);
    }
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &original);
    assert!(!song.can_undo());
    for _ in 0..3 {
        song.redo(song.stamp()).unwrap();
    }
    let row = &song.document().manifest()["tracks"][0];
    assert_eq!(row["volume"], 0.6);
    assert_eq!(row["mute"], false);
    assert_eq!(row["sends"][0], 0.8);
    assert_eq!(song.document().manifest()["transport"]["bpm"], 130.);
    assert!(!song.can_redo());
}

#[test]
fn manual_mix_follows_the_track_across_reordering_and_keeps_grouped_commands_undoable() {
    let mut song =
        session(json!([{"type":0,"solo":true,"muteBeforeSolo":true},{"type":0},{"type":2}]));
    let track = song.track_id(0).unwrap();
    song.apply(song.stamp(), &[Command::MoveTrack { track, index: 1 }])
        .unwrap();
    assert_eq!(song.track_index(track), Some(1));
    let mute = |value| Command::SetMute { track, value };
    let send = |value| Command::SetSend {
        track,
        bus: 0,
        value,
    };
    song.apply_manual(song.stamp(), &[mute(true)]).unwrap();
    song.apply_manual(song.stamp(), &[send(0.4)]).unwrap();
    song.undo(song.stamp()).unwrap();
    let tracks = &song.document().manifest()["tracks"];
    assert_eq!(song.track_index(track), Some(0));
    assert_eq!(tracks[0]["mute"], true);
    assert_eq!(tracks[0]["solo"], false);
    assert!(tracks[0].get("muteBeforeSolo").is_none());
    assert_eq!(tracks[0]["sends"][0], 0.4);
    assert!(tracks[1]["mute"].is_null() && tracks[1]["sends"].is_null());
    let before = song.document().manifest().clone();
    song.apply_manual(song.stamp(), &[mute(false), send(0.9)])
        .unwrap();
    assert!(!song.can_redo());
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &before);
    assert!(!song.can_undo());
    song.apply(song.stamp(), &[mute(false)]).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &before);
}

#[test]
fn manual_mix_keeps_a_valid_set_of_sends_when_undo_restores_an_output() {
    let mut song = session(json!([
        {"type":2,"returnIndex":0,"sends":[0,0.5]},
        {"type":2,"returnIndex":1,"mainOutput":2},
        {"type":2,"returnIndex":2}
    ]));
    let a = song.track_id(0).unwrap();
    let b = song.track_id(1).unwrap();
    let c = song.track_id(2).unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetTrackOutput {
            track: b,
            output: TrackOutput::Default,
        }],
    )
    .unwrap();
    // The current paths A -> B and C -> A are safe while B has no output to C.
    for (track, bus, value) in [(c, 0, 0.7), (a, 1, 0.)] {
        song.apply_manual(song.stamp(), &[Command::SetSend { track, bus, value }])
            .unwrap();
    }
    song.undo(song.stamp()).unwrap();
    let tracks = &song.document().manifest()["tracks"];
    assert_eq!(tracks[1]["mainOutput"], 2);
    assert_eq!(tracks[0]["sends"][1], 0.);
    assert_eq!(tracks[2]["sends"][0], 0.7);
    ndms_session::validate_audio_routes(song.document().manifest()).unwrap();
}

#[test]
fn manual_mix_does_not_redirect_a_send_or_create_feedback_on_undo() {
    let mut song =
        session(json!([{"type":0},{"type":2,"returnIndex":0},{"type":2,"returnIndex":1}]));
    let track = song.track_id(0).unwrap();
    let room = song.track_id(1).unwrap();
    let send = Command::SetSend {
        track,
        bus: 0,
        value: 0.5,
    };
    song.apply(song.stamp(), &[Command::DeleteTrack { track: room }])
        .unwrap();
    song.apply_manual(song.stamp(), std::slice::from_ref(&send))
        .unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.track_id(1), Some(room));
    assert!(song.document().manifest()["tracks"][0]["sends"].is_null());
    let route = |output| Command::SetTrackOutput {
        track: room,
        output,
    };
    song.apply(song.stamp(), &[route(TrackOutput::Track { track })])
        .unwrap();
    let blocked = song.stamp();
    assert!(
        song.apply_manual(blocked, std::slice::from_ref(&send))
            .is_err()
    );
    assert_eq!(song.stamp(), blocked);
    song.apply(song.stamp(), &[route(TrackOutput::Default)])
        .unwrap();
    song.apply_manual(song.stamp(), &[send]).unwrap();
    song.undo(song.stamp()).unwrap();
    let tracks = &song.document().manifest()["tracks"];
    assert_eq!(tracks[1]["mainOutput"], 0);
    assert!(tracks[0]["sends"].is_null());
    ndms_session::validate_audio_routes(song.document().manifest()).unwrap();
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest()["tracks"][0]["sends"][0], 0.5);
}

#[test]
fn invalid_routing_batch_keeps_prior_state() {
    let mut session = session(json!([{"type":0},{"type":2,"returnIndex":0}]));
    let a = session.track_id(0).unwrap();
    let b = session.track_id(1).unwrap();
    let stamp = session.stamp();
    assert!(matches!(
        session.apply(
            stamp,
            &[
                Command::SetSend {
                    track: a,
                    bus: 0,
                    value: 0.5
                },
                Command::SetTrackOutput {
                    track: b,
                    output: TrackOutput::Track { track: a }
                },
                Command::SetArmed {
                    track: a,
                    value: true
                },
            ]
        ),
        Err(SessionError::InvalidEdit(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(session.document().manifest()["tracks"][0]["sends"].is_null());
    assert!(!session.can_undo());
    session
        .apply(
            stamp,
            &[
                Command::SetSend {
                    track: a,
                    bus: 0,
                    value: 0.5,
                },
                Command::SetSendPre {
                    track: a,
                    bus: 0,
                    value: true,
                },
            ],
        )
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["sendPre"],
        json!([true])
    );
}

#[test]
fn adoption_proves_recording_append_and_preserves_prior_note_ids() {
    let scratch = Scratch::new();
    let mut session = session(json!([{"type":1,"name":"MIDI","midiClips":[{
        "startBeat":0,"lengthBeats":4,"notes":[{"start":0,"length":0.5,"velocity":0.5,"pitch":60,"unknown":99}]
    }]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    let old = session.document().manifest().clone();
    let mut next = old.clone();
    next["uid"] = json!("13f1f16e-43fa-4673-b1ba-4d6ae07c7779");
    next["tracks"][0]["midiClips"][0]["lengthBeats"] = json!(5.);
    next["tracks"][0]["midiClips"][0]["notes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"start":4.,"length":0.25,"pitch":61}));
    let bundle = scratch.0.join("recorded.nota");
    fs::create_dir(&bundle).unwrap();
    let source = bundle.join("project.json");
    let mut altered = next.clone();
    altered["tracks"][0]["midiClips"][0]["notes"][0]["unknown"] = json!(12);
    fs::write(&source, serde_json::to_vec(&altered).unwrap()).unwrap();
    let stamp = session.stamp();
    assert!(
        session
            .commit_recorded_bundle(stamp, ProjectDocument::open(&bundle).unwrap())
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    fs::write(&source, serde_json::to_vec(&next).unwrap()).unwrap();
    session
        .commit_recorded_bundle(stamp, ProjectDocument::open(&bundle).unwrap())
        .unwrap();
    assert!(!session.is_dirty());
    assert_eq!(session.note_id(clip, 0), Some(note));
    let recorded = session.note_id(clip, 1).unwrap();
    assert_ne!(note, recorded);
    session.undo(session.stamp()).unwrap();
    assert!(session.is_dirty());
    assert_eq!(session.note_id(clip, 0), Some(note));
    assert_eq!(session.note_id(clip, 1), None);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.note_id(clip, 1), Some(recorded));
}

#[test]
fn insert_device_and_edit_midi_curves_on_real_dto_fields() {
    let mut session = session(json!([{"type":1,"instrument":{"kind":-2},"midiClips":[{
        "startBeat":0,"lengthBeats":4,"notes":[{"start":0,"length":0.5,"velocity":0.5,"pitch":60}],
        "controllers":[{"ctl":128,"beats":[0,2],"values":[0,0.25],"curves":[0,0.5],"unknown":true}]
    }]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::InsertDevice {
                    track,
                    kind: DeviceKind::Instrument,
                    builtin_kind: 0,
                    index: 0,
                },
                Command::InsertDevice {
                    track,
                    kind: DeviceKind::Midi,
                    builtin_kind: 4,
                    index: 0,
                },
                Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 4,
                    index: 0,
                },
                Command::SetNotePitch { note, pitch: 61 },
                Command::SetNoteVelocity {
                    note,
                    velocity: 0.75,
                },
                Command::SetNoteLength { note, length: 1. },
                Command::SetControllerPoint {
                    clip,
                    controller: 128,
                    beat: 1.,
                    value: Some(-0.5),
                },
            ],
        )
        .unwrap();
    let node = &session.document().manifest()["tracks"][0];
    assert_eq!(node["instrument"]["kind"], 0);
    assert_eq!(node["midiEffects"][0]["kind"], 4);
    assert_eq!(node["devices"][0]["builtinKind"], 4);
    assert_eq!(node["midiClips"][0]["notes"][0]["pitch"], 61);
    assert_eq!(
        node["midiClips"][0]["notes"][0]["velocity"].as_f64(),
        Some(0.75)
    );
    assert_eq!(
        node["midiClips"][0]["notes"][0]["length"].as_f64(),
        Some(1.)
    );
    assert_eq!(
        node["midiClips"][0]["controllers"][0]["values"],
        json!([0, -0.5, 0.25])
    );
    assert_eq!(
        node["midiClips"][0]["controllers"][0]["curves"],
        json!([0, 0, 0.5])
    );
    assert_eq!(node["midiClips"][0]["controllers"][0]["unknown"], true);
    let synth = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(
        session
            .device_id(track, DeviceKind::Instrument, 0)
            .is_none()
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(synth)
    );
}

#[test]
fn left_midi_trim_keeps_absolute_note_time_and_does_not_change_link_peers() {
    let source = json!({
        "startBeat":4,
        "lengthBeats":4,
        "clipSourceId":13,
        "notes":[{
            "start":0.5,"length":2,"pitch":60,"velocity":0.75,
            "mpe":{"pressure":[0,0.25]},"noteExtension":13
        }],
        "controllers":[{"ctl":64,"beats":[0,2],"values":[1,0],"extension":true}],
        "events":[{"beat":2,"channel":1,"program":2}],
        "velocityEnvelope":[{"beat":1,"value":0.8}],
        "volumeEnvelope":[{"beat":1,"value":0.5}]
    });
    let mut session = session(json!([{"type":1,"midiClips":[source,source]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    let baseline = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[Command::TrimMidiClipStart {
                clip,
                start_beat: 5.,
            }],
        )
        .unwrap();
    let clips = &session.document().manifest()["tracks"][0]["midiClips"];
    let edited = &clips[0];
    assert_eq!(edited["startBeat"].as_f64(), Some(5.));
    assert_eq!(edited["lengthBeats"].as_f64(), Some(3.));
    assert!(edited.get("clipSourceId").is_none());
    assert_eq!(edited["notes"][0]["start"].as_f64(), Some(-0.5));
    assert_eq!(edited["notes"][0]["mpe"], source["notes"][0]["mpe"]);
    assert_eq!(edited["notes"][0]["noteExtension"], 13);
    assert_eq!(edited["controllers"][0]["beats"], json!([-1., 1.]));
    assert_eq!(edited["controllers"][0]["extension"], true);
    assert_eq!(edited["events"][0]["beat"].as_f64(), Some(1.));
    assert_eq!(edited["volumeEnvelope"][0]["beat"].as_f64(), Some(0.));
    assert_eq!(clips[1], baseline["tracks"][0]["midiClips"][1]);
    assert_eq!(session.note_id(clip, 0), Some(note));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &baseline);
}

#[test]
fn left_trim_of_looped_clip_preserves_source_and_adjusts_phase() {
    let mut session = session(json!([{"type":1,"midiClips":[{
        "startBeat":4,"lengthBeats":8,"clipSourceId":13,
        "loop":{"begin":0,"end":4,"offset":0,"extension":"keep"},
        "notes":[{"start":0.5,"length":2,"pitch":60}]
    }]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::TrimMidiClipStart {
                clip,
                start_beat: 5.,
            }],
        )
        .unwrap();
    let edited = &session.document().manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(edited["startBeat"].as_f64(), Some(5.));
    assert_eq!(edited["lengthBeats"].as_f64(), Some(7.));
    assert_eq!(edited["clipSourceId"], 13);
    assert_eq!(edited["loop"]["offset"].as_f64(), Some(1.));
    assert_eq!(edited["loop"]["extension"], "keep");
    assert_eq!(edited["notes"][0]["start"].as_f64(), Some(0.5));
}

#[test]
fn joint_midi_trim_preserves_authored_data_and_updates_loop_duration() {
    let source = json!({
        "startBeat":4,"lengthBeats":4,"clipSourceId":13,
        "notes":[{"start":0.5,"length":2,"pitch":60,"extension":{"pressure":[0,0.25]}}],
        "controllers":[{"ctl":64,"beats":[0,2],"values":[1,0],"extension":true}],
        "events":[{"beat":2,"channel":1,"program":2}],
        "volumeEnvelope":[{"beat":1,"value":0.5,"extension":true}],
        "futureAutomation":{"retain":[0,0.2]}
    });
    let mut looped = source.clone();
    looped["loop"] = json!({"begin":0,"end":4,"offset":1,"duration":4,"extension":true});
    let mut session = session(json!([{"type":1,"midiClips":[source,looped]}]));
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    let baseline = session.document().manifest().clone();
    let original_stamp = session.stamp();
    let trim = |index, start_beat, length| Command::SetArrangementClipPlacement {
        track,
        index,
        start_beat,
        length_beats: length,
    };

    // ClipArrangementOps.cpp:430-455 trimClip accepts an edge inside a note and keeps the note.
    session.apply(original_stamp, &[trim(0, 4.5, 1.)]).unwrap();
    let hidden = &session.document().manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(hidden["startBeat"], 4.5);
    assert_eq!(hidden["lengthBeats"], 1.);
    assert_eq!(
        hidden["notes"],
        json!([{"start":0.,"length":2,"pitch":60,"extension":{"pressure":[0,0.25]}}])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &baseline);
    // 1e-4 beat stays the shortest clip (ClipArrangementOps.cpp:428).
    let stamp = session.stamp();
    assert!(session.apply(stamp, &[trim(0, 4.5, 0.00005)]).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &baseline);

    session.apply(stamp, &[trim(0, 9., 3.)]).unwrap();
    let clips = &session.document().manifest()["tracks"][0]["midiClips"];
    let mut expected = baseline["tracks"][0]["midiClips"][0].clone();
    expected["startBeat"] = json!(9.);
    expected["lengthBeats"] = json!(3.);
    expected.as_object_mut().unwrap().remove("clipSourceId");
    expected["notes"][0]["start"] = json!(-4.5);
    expected["controllers"][0]["beats"] = json!([-5., -3.]);
    expected["events"][0]["beat"] = json!(-3.);
    expected["volumeEnvelope"][0]["beat"] = json!(-4.);
    assert_eq!(clips[0], expected);
    assert_eq!(clips[1], baseline["tracks"][0]["midiClips"][1]);
    assert_eq!(session.note_id(clip, 0), Some(note));

    session.apply(session.stamp(), &[trim(1, 9., 2.)]).unwrap();
    let edited = &session.document().manifest()["tracks"][0]["midiClips"][1];
    let mut looped = baseline["tracks"][0]["midiClips"][1].clone();
    looped["startBeat"] = json!(9.);
    looped["lengthBeats"] = json!(2.);
    looped["loop"]["offset"] = json!(6.);
    looped["loop"]["duration"] = json!(2.);
    assert_eq!(edited, &looped);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &baseline);
}

#[test]
fn joint_audio_trim_uses_project_tempo_and_pitch_and_preserves_loop_timing() {
    let root = Scratch::new();
    let selected = root.0.join("trim.wav");
    wav(&selected);
    let mut session = session(json!([{"type":0}]));
    let track = session.track_id(0).unwrap();
    session
        .import_audio_named(session.stamp(), track, 0.5, &root.0, &selected, "Recording")
        .unwrap();
    let mut manifest = session.document().manifest().clone();
    manifest["master"]["automation"] = json!([{"target":6,"points":[
        {"beat":0,"value":120},{"beat":1,"value":120},{"beat":1,"value":240}
    ]}]);
    let audio = &mut manifest["tracks"][0]["audioClips"][0];
    audio["sourceOffsetFrames"] = json!(4000.);
    audio["lengthFrames"] = json!(42000);
    audio["pitchSemitones"] = json!(12);
    let mut looped = audio.clone();
    looped["loop"] = json!({"begin":0,"end":0.5,"offset":0.125,"duration":2,"unknown":true});
    looped["loopTiming"] = json!({"offset":0.25,"duration":3,"fades":1,"extension":19});
    let mut retained = audio.clone();
    retained["retainedTiming"] = json!({"startSeconds":0.25,"endSeconds":0.75});
    manifest["tracks"][0]["audioClips"]
        .as_array_mut()
        .unwrap()
        .extend([looped.clone(), retained]);
    session.replace(session.document().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let baseline = session.document().manifest().clone();
    let trim = |index, start_beat, length| Command::SetArrangementClipPlacement {
        track,
        index,
        start_beat,
        length_beats: length,
    };
    let initial = session.stamp();
    assert!(session.apply(initial, &[trim(0, 0., 1.)]).is_err());
    assert!(session.apply(initial, &[trim(2, 0.75, 0.5)]).is_err());
    assert_eq!(session.stamp(), initial);
    assert_eq!(session.document().manifest(), &baseline);

    session
        .apply(initial, &[trim(0, 0.75, 0.5), trim(1, 0.75, 1.)])
        .unwrap();
    let edited = &session.document().manifest()["tracks"][0]["audioClips"];
    // 0.25 beats at 120 BPM = 0.125 s, followed by 0.25 beats at 240 BPM = 0.0625 s.
    // The octave pitch shift advances the source at 96,000 frames/s.
    assert_eq!(edited[0]["sourceOffsetFrames"], 16000.0);
    assert_eq!(edited[0]["lengthFrames"], 18000);
    looped["startBeat"] = json!(0.75);
    looped["loop"]["offset"] = json!(0.375);
    looped["loop"]["duration"] = json!(1.);
    looped["loopTiming"]["offset"] = json!(0.5);
    assert_eq!(edited[1], looped);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &baseline);
}

#[test]
fn a_bad_tail_cannot_publish_an_import_or_a_history_entry() {
    let root = Scratch::new();
    let selected = root.0.join("tail.wav");
    wav(&selected);
    let mut bytes = fs::read(&selected).unwrap();
    let end = bytes.len();
    bytes[end - 4..].copy_from_slice(&f32::NAN.to_le_bytes());
    fs::write(&selected, bytes).unwrap();
    let mut session = session(json!([{"type":0}]));
    let track = session.track_id(0).unwrap();
    let before = session.stamp();
    assert!(
        session
            .import_audio(before, track, 0.0, &root.0, &selected)
            .is_err()
    );
    assert_eq!(session.stamp(), before);
    assert!(!session.can_undo());
}

#[test]
fn relink_uses_pcm_identity_only_on_missing_sample_fields_and_undoes_as_one_edit() {
    let root = Scratch::new();
    let source = root.0.join("別の場所.wav");
    wav(&source);
    let (audio, channels) = Audio::read_with_channels(&source).unwrap();
    let info = ndms_project::PreparedAudioInfo::from_pcm(&audio, channels).unwrap();
    let reference = ndms_project::sample_reference(&info.digest);
    let other = "samples/00000000000000000000000000000000.wav";
    let mut session = session(json!([{"type":0,"audioClips":[
        {"sample":reference, "name":"One", "extra":{"sample":reference}},
        {"sample":other, "name":"Two"},
        {"sample":reference, "name":"Three"}
    ]}]));
    let before = session.stamp();
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let wrong = root.0.join("wrong.wav");
    audio.write_wav(&wrong).unwrap();
    let open = |path: &Path| fs::File::open(path).unwrap();
    assert!(
        session.prepare_sample_relink()(open(&wrong)).is_err(),
        "same PCM but different channel count"
    );
    assert_eq!(session.stamp(), before);
    let stale = session.prepare_sample_relink();
    let (edit, count) = session.prepare_sample_relink()(open(&source)).unwrap();
    assert_eq!(count, 2);
    session.commit_preview(edit).unwrap();
    let current = session.document();
    let clips = &current.manifest()["tracks"][0]["audioClips"];
    assert_eq!(clips[0]["sample"], clips[2]["sample"]);
    assert_eq!(clips[0]["extra"]["sample"], reference);
    assert_eq!(clips[1]["sample"], other);
    let path = current
        .resolve_sample(clips[0]["sample"].as_str().unwrap())
        .unwrap();
    assert_ne!(path, source);
    assert!(current.resolve_sample(wrong.to_str().unwrap()).is_err());
    assert_eq!(Audio::read(&path).unwrap().frames, audio.frames);
    assert!(session.prepare_sample_relink()(open(&source)).is_err());
    assert!(matches!(
        session.commit_preview(stale(open(&source)).unwrap().0),
        Err(SessionError::Stale { .. })
    ));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(clip));
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["sample"],
        reference
    );
    assert!(
        session
            .document()
            .resolve_sample(path.to_str().unwrap())
            .is_err()
    );
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session
            .document()
            .resolve_sample(path.to_str().unwrap())
            .unwrap(),
        path
    );
}

#[test]
fn editor_split_fades_fit_short_pieces_and_their_existing_stages() {
    let root = Scratch::new();
    let sample = root.0.join("short.wav");
    wav(&sample);
    let mut session = session(json!([{"type":0}]));
    let track = session.track_id(0).unwrap();
    session
        .import_audio_named(session.stamp(), track, 1.0, &root.0, &sample, "Short")
        .unwrap();
    let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::SetAudioClipTrim {
                    clip,
                    source_offset_frames: 0.0,
                    length_frames: 240,
                },
                Command::SetAudioClipAdsr {
                    clip,
                    adsr: ClipAdsr {
                        attack: 0.0045,
                        decay: 0.00025,
                        release: 0.001,
                        ..ClipAdsr::default()
                    },
                },
            ],
        )
        .unwrap();

    let before = session.stamp();
    let command = |split_frame| Command::SplitAudioClipInEditor {
        clip,
        split_frame,
        fade_at_cut: true,
    };
    for frame in [0, 240] {
        assert!(matches!(
            session.apply(before, &[command(frame)]),
            Err(SessionError::InvalidEdit(_))
        ));
        assert_eq!(session.stamp(), before);
    }
    session.apply(before, &[command(120)]).unwrap();

    let halves = &session.document().manifest()["tracks"][0]["audioClips"];
    let release_at_cut = halves[0]["adsr"]["release"].as_f64().unwrap();
    let attack_at_cut = halves[1]["adsr"]["attack"].as_f64().unwrap();
    assert!((release_at_cut - 0.00025).abs() < 1e-12);
    assert!((attack_at_cut - 0.0025).abs() < 1e-12);
    assert_eq!(halves[0]["adsr"]["attack"], 0.0045);
    assert_eq!(halves[0]["adsr"]["decay"], 0.00025);
    assert_eq!(halves[1]["adsr"]["release"], 0.001);

    let right = session.clip_id(track, ClipKind::Audio, 1).unwrap();
    let before = session.stamp();
    assert!(matches!(
        session.apply(
            before,
            &[Command::SplitAudioClip {
                clip: right,
                split_frame: 60
            }]
        ),
        Err(SessionError::InvalidEdit(_))
    ));
    let adsr = session.document().manifest()["tracks"][0]["audioClips"][1]["adsr"].clone();
    session
        .apply(
            before,
            &[Command::SetAudioClipTrim {
                clip: right,
                source_offset_frames: 120.,
                length_frames: 100,
            }],
        )
        .unwrap();
    let trimmed = &session.document().manifest()["tracks"][0]["audioClips"][1];
    assert_eq!(trimmed["adsr"], adsr);
    assert_eq!(trimmed["lengthFrames"], 100);
    let before = session.undo(session.stamp()).unwrap();
    session
        .apply(
            before,
            &[Command::SplitAudioClipInEditor {
                clip: right,
                split_frame: 60,
                fade_at_cut: true,
            }],
        )
        .unwrap();
    let pieces = &session.document().manifest()["tracks"][0]["audioClips"];
    assert_eq!(pieces.as_array().unwrap().len(), 3);
    assert_eq!(pieces[1]["sourceOffsetFrames"], 120.0);
    assert_eq!(pieces[2]["sourceOffsetFrames"], 180.0);
    assert_eq!(pieces[1]["lengthFrames"], 60);
    assert_eq!(pieces[2]["lengthFrames"], 60);
    assert_eq!(pieces[2]["adsr"]["release"], 0.001);
}

#[test]
fn imported_tempo_and_pitch_use_one_validated_undo_and_reject_bad_adjustments() {
    use ndms_session::AudioImportOptions;
    let root = Scratch::new();
    let path = root.0.join("loop.wav");
    wav(&path);
    let mut session = session(json!([{"type":0}]));
    let track = session.track_id(0).unwrap();
    let before = session.stamp();
    for (bpm, transpose) in [(f64::NAN, 0), (-10., 0), (120., 6), (120., -7)] {
        assert!(
            session
                .import_selected_audio(
                    before,
                    track,
                    0.,
                    &root.0,
                    &path,
                    AudioImportOptions {
                        name: None,
                        warp_bpm: Some(bpm),
                        transpose
                    }
                )
                .is_err()
        );
        assert_eq!(session.stamp(), before);
        assert_eq!(session.document().sample_files().count(), 0);
    }
    let applied = session
        .import_selected_audio(
            before,
            track,
            0.,
            &root.0,
            &path,
            AudioImportOptions {
                name: Some("Shifted"),
                warp_bpm: Some(119.6),
                transpose: -6,
            },
        )
        .unwrap();
    let clip = &session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip["pitchSemitones"], -6);
    assert_eq!(clip["warpEnabled"], 1);
    assert_eq!(clip["warpMode"], 3);
    assert_eq!(clip["warpBeats"], 2.0);
    assert_eq!(
        clip["warpMarkers"],
        json!([{"beat":0.,"src":0.},{"beat":2.,"src":48000.}])
    );
    assert_eq!(applied.revision, before.revision + 1);
    session.undo(applied).unwrap();
    assert_eq!(session.document().sample_files().count(), 0);
    assert!(session.clip_id(track, ClipKind::Audio, 0).is_none());
}

#[test]
fn f2418_manual_solo_roundtrips_saved_mute_without_eating_redo() {
    let mut song = session(json!([{"type":1,"mute":true},{"type":0}]));
    let first = song.track_id(0).unwrap();
    let second = song.track_id(1).unwrap();
    let solo = |track, value| Command::SetSolo { track, value };
    let initial = song.stamp();
    song.apply_manual(initial, &[solo(first, true)]).unwrap();
    assert!(!song.can_undo());
    assert!(song.is_dirty());
    assert!(song.apply_manual(initial, &[solo(second, true)]).is_err());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("solo.nota");
    song.mark_saved_as(ndms_storage::save_as(song.document(), &path).unwrap())
        .unwrap();
    assert!(!song.is_dirty());
    let mut reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let row = &reopened.document().manifest()["tracks"][0];
    assert_eq!(row["solo"], true);
    assert_eq!(row["mute"], false);
    assert_eq!(row["muteBeforeSolo"], true);
    let track = reopened.track_id(0).unwrap();
    reopened
        .apply_manual(reopened.stamp(), &[solo(track, false)])
        .unwrap();
    assert_eq!(reopened.document().manifest()["tracks"][0]["mute"], true);
    assert!(!reopened.can_undo());

    song.apply_manual(
        song.stamp(),
        &[Command::SetPan {
            track: first,
            value: 0.25,
        }],
    )
    .unwrap();
    song.undo(song.stamp()).unwrap();
    assert!(!song.is_dirty());
    song.apply_manual(song.stamp(), &[solo(first, false), solo(second, true)])
        .unwrap();
    assert!(song.can_redo());
    assert!(!song.can_undo());
    song.redo(song.stamp()).unwrap();
    let tracks = &song.document().manifest()["tracks"];
    assert_eq!(tracks[0]["pan"], 0.25);
    assert_eq!(tracks[0]["mute"], true);
    assert!(tracks[0].get("muteBeforeSolo").is_none());
    assert_eq!(tracks[1]["solo"], true);

    song.apply(song.stamp(), &[solo(first, true), solo(second, false)])
        .unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest()["tracks"][1]["solo"], true);
    assert_eq!(song.document().manifest()["tracks"][0]["mute"], true);
}

#[test]
fn f2418_history_separates_mixer_steps_from_every_other_edit() {
    let start = || {
        let document = ProjectDocument::new()
            .with_manifest(json!({"formatVersion": 39, "tracks": [
                {"type": 1, "volume": 1.0}, {"type": 1, "volume": 1.0},
                {"type": 1, "volume": 1.0, "midiClips": [{"startBeat": 0, "lengthBeats": 4,
                    "notes": [{"pitch": 60, "start": 0, "length": 1}]}]}
            ]}))
            .unwrap();
        ProjectSession::new(document)
    };
    let check = |song: &mut ProjectSession, only_mixer: bool, name: &str| {
        assert_eq!(
            song.next_mixer_step(false).unwrap().is_some(),
            only_mixer,
            "undo {name}"
        );
        assert!(song.next_mixer_step(true).unwrap().is_none());
        let edited = song.document().manifest().clone();
        song.undo(song.stamp()).unwrap();
        assert_eq!(
            song.next_mixer_step(true).unwrap().is_some(),
            only_mixer,
            "redo {name}"
        );
        assert!(song.next_mixer_step(false).unwrap().is_none());
        song.redo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &edited, "{name}");
    };
    let mixer: [fn(&ProjectSession) -> Vec<Command>; 6] = [
        |song| {
            vec![Command::SetVolume {
                track: song.track_id(0).unwrap(),
                value: 0.5,
            }]
        },
        |song| {
            vec![Command::SetPan {
                track: song.track_id(0).unwrap(),
                value: 0.5,
            }]
        },
        |_| vec![Command::SetMasterVolume { volume: 0.5 }],
        |_| vec![Command::SetMasterPan { pan: 0.5 }],
        |song| {
            let track = song.track_id(0).unwrap();
            vec![
                Command::SetMute { track, value: true },
                Command::SetVolume { track, value: 0.5 },
            ]
        },
        |song| {
            vec![Command::RenameTrack {
                track: song.track_id(0).unwrap(),
                name: "Keys".into(),
            }]
        },
    ];
    for (index, edit) in mixer.iter().enumerate() {
        let mut song = start();
        assert!(song.next_mixer_step(false).unwrap().is_none());
        let commands = edit(&song);
        song.apply(song.stamp(), &commands).unwrap();
        // Only the batch that mutes a track changes more than faders, a name or a color.
        let step = song.next_mixer_step(false).unwrap().unwrap();
        assert_eq!(step.reroutes, index == 4, "mixer {index}");
        assert_eq!(step.faders.len(), usize::from(index != 5), "mixer {index}");
        check(&mut song, true, &format!("mixer {index}"));
    }

    // Two empty tracks look the same after they trade places.
    let mut song = start();
    let track = song.track_id(0).unwrap();
    song.apply(song.stamp(), &[Command::MoveTrack { track, index: 1 }])
        .unwrap();
    assert_eq!(
        song.document().manifest(),
        start().document().manifest(),
        "the rows alone cannot show the move"
    );
    check(&mut song, false, "track order");

    // A batch that also edits something else is not a mixer step.
    let mut song = start();
    let track = song.track_id(0).unwrap();
    song.apply(
        song.stamp(),
        &[
            Command::SetVolume { track, value: 0.5 },
            Command::SetTempo { bpm: 90. },
        ],
    )
    .unwrap();
    check(&mut song, false, "fader and tempo");

    let mut song = start();
    let track = song.track_id(2).unwrap();
    let clip = song.clip_id(track, ClipKind::Midi, 0).unwrap();
    let note = song.note_id(clip, 0).unwrap();
    song.apply(song.stamp(), &[Command::MoveNote { note, start: 1. }])
        .unwrap();
    check(&mut song, false, "note start");
}
