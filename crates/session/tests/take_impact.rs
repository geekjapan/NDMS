// SPDX-License-Identifier: AGPL-3.0-only

//! What an edit changes under a running take. Nota ea4778c2 records through every edit.

use ndms_project::ProjectDocument;
use ndms_session::{
    ClipKind, Command, MidiInputRouting, ProjectSession, SessionSlotPatch, TakeImpact, TrackId,
    TrackKind,
};
use serde_json::{Value, json};

const NONE: TakeImpact = TakeImpact {
    tempo: false,
    tempo_lane: false,
    loop_region: false,
    scenes: false,
    inputs: false,
    changed_slots: Vec::new(),
};

fn song(edit: impl FnOnce(&mut Value)) -> ProjectSession {
    let mut manifest = json!({
        "formatVersion": 39, "sceneCount": 2, "transport": {"bpm": 120},
        "tracks": [
            {"type": 1, "volume": 1.0},
            {"type": 1, "volume": 1.0},
            {"type": 1, "volume": 1.0, "midiClips": [{"startBeat": 0, "lengthBeats": 4,
                "notes": [{"pitch": 60, "start": 0, "length": 1}]}]},
            {"type": 0, "volume": 1.0},
            // Recorded from the audio track above, which is the fourth.
            {"type": 0, "volume": 1.0, "armed": true, "monitor": true, "recordInput": 5}
        ]
    });
    edit(&mut manifest);
    ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
}

/// The edit, its undo and its redo must all report `expected`, before anything changes.
fn check(name: &str, song: &mut ProjectSession, commands: &[Command], expected: &TakeImpact) {
    let stamp = song.stamp();
    let before = song.document().manifest().clone();
    assert_eq!(&song.take_impact(commands).unwrap(), expected, "{name}");
    assert_eq!(
        (song.stamp(), song.document().manifest()),
        (stamp, &before),
        "{name}"
    );
    song.apply(stamp, commands).unwrap();
    let edited = song.document().manifest().clone();
    let undo = song.history_take_impact(false).unwrap();
    assert_eq!(undo.as_ref(), Some(expected), "undo {name}");
    assert_eq!(song.history_take_impact(true).unwrap(), None, "{name}");
    song.undo(song.stamp()).unwrap();
    let redo = song.history_take_impact(true).unwrap();
    assert_eq!(redo.as_ref(), Some(expected), "redo {name}");
    assert_eq!(song.history_take_impact(false).unwrap(), None, "{name}");
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &edited, "{name}");
}

#[test]
fn f2418_edits_that_leave_a_take_alone_have_no_impact() {
    type Edit = fn(&ProjectSession) -> Vec<Command>;
    let edits: [(&str, Edit); 12] = [
        ("volume", |song| {
            let track = song.track_id(0).unwrap();
            vec![Command::SetVolume { track, value: 0.5 }]
        }),
        ("pan", |song| {
            let track = song.track_id(0).unwrap();
            vec![Command::SetPan { track, value: 0.5 }]
        }),
        ("master volume", |_| {
            vec![Command::SetMasterVolume { volume: 0.5 }]
        }),
        ("master pan", |_| vec![Command::SetMasterPan { pan: 0.5 }]),
        ("mute with a fader", |song| {
            let track = song.track_id(0).unwrap();
            vec![
                Command::SetMute { track, value: true },
                Command::SetVolume { track, value: 0.5 },
            ]
        }),
        ("name", |song| {
            vec![Command::RenameTrack {
                track: song.track_id(0).unwrap(),
                name: "Keys".into(),
            }]
        }),
        // Both rows are equal, and the recorded source changes its number.
        ("track order", |song| {
            let track = song.track_id(0).unwrap();
            vec![Command::MoveTrack { track, index: 4 }]
        }),
        ("new track", |_| {
            vec![Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "New".into(),
            }]
        }),
        ("another track", |song| {
            let track = song.track_id(1).unwrap();
            vec![Command::DeleteTrack { track }]
        }),
        ("the recorded source", |song| {
            let track = song.track_id(3).unwrap();
            vec![Command::DeleteTrack { track }]
        }),
        ("the recording track", |song| {
            let track = song.track_id(4).unwrap();
            vec![Command::DeleteTrack { track }]
        }),
        ("note start", |song| {
            let track = song.track_id(2).unwrap();
            let clip = song.clip_id(track, ClipKind::Midi, 0).unwrap();
            let note = song.note_id(clip, 0).unwrap();
            vec![Command::MoveNote { note, start: 1. }]
        }),
    ];
    for (name, edit) in edits {
        let mut song = song(|_| {});
        assert_eq!(song.history_take_impact(false).unwrap(), None);
        let commands = edit(&song);
        check(name, &mut song, &commands, &NONE);
    }
}

#[test]
fn f2418_edits_of_the_clock_rows_or_inputs_show_their_impact() {
    type Edit = fn(&ProjectSession) -> Vec<Command>;
    let tempo = TakeImpact {
        tempo: true,
        ..NONE
    };
    let inputs = TakeImpact {
        inputs: true,
        ..NONE
    };
    let edits: [(&str, Edit, &TakeImpact); 9] = [
        ("tempo", |_| vec![Command::SetTempo { bpm: 90. }], &tempo),
        (
            "fader and tempo",
            |song| {
                let track = song.track_id(0).unwrap();
                vec![
                    Command::SetVolume { track, value: 0.5 },
                    Command::SetTempo { bpm: 90. },
                ]
            },
            &tempo,
        ),
        (
            "loop",
            |_| {
                vec![Command::SetLoop {
                    enabled: true,
                    start_beat: 0.,
                    end_beat: 4.,
                }]
            },
            &TakeImpact {
                loop_region: true,
                ..NONE
            },
        ),
        (
            "scene",
            |_| vec![Command::DeleteSessionScene { scene: 1 }],
            &TakeImpact {
                scenes: true,
                ..NONE
            },
        ),
        (
            "armed track",
            |song| {
                let track = song.track_id(1).unwrap();
                vec![Command::SetArmed { track, value: true }]
            },
            &inputs,
        ),
        (
            "monitoring",
            |song| {
                let track = song.track_id(4).unwrap();
                vec![Command::SetInputMonitor {
                    track,
                    value: false,
                }]
            },
            &inputs,
        ),
        (
            "audio input",
            |song| {
                let track = song.track_id(4).unwrap();
                vec![Command::SetTrackRecordInput {
                    track,
                    input: ndms_session::RecordInput::Hardware { first: 1, width: 2 },
                }]
            },
            &inputs,
        ),
        (
            "MIDI input",
            |song| {
                let track = song.track_id(0).unwrap();
                vec![Command::SetTrackMidiInput {
                    track,
                    input: MidiInputRouting::Ports(Default::default()),
                }]
            },
            &inputs,
        ),
        (
            "another source",
            |song| {
                let track = song.track_id(4).unwrap();
                vec![Command::SetTrackRecordInput {
                    track,
                    input: ndms_session::RecordInput::Master,
                }]
            },
            &inputs,
        ),
    ];
    for (name, edit, expected) in edits {
        let mut song = song(|_| {});
        let commands = edit(&song);
        check(name, &mut song, &commands, expected);
    }

    // A lane decides the tempo, whatever the edit does to the value below it.
    let song = song(|manifest| {
        manifest["master"] = json!({"automation": [{"target": 6,
            "points": [{"beat": 0, "value": 120}, {"beat": 4, "value": 90}]}]});
    });
    let edit = song.take_impact(&[Command::SetTempo { bpm: 90. }]);
    assert_eq!(
        edit.unwrap(),
        TakeImpact {
            tempo_lane: true,
            ..tempo
        }
    );
}

/// A take records into its slot as it found it, so an edit may not fill, empty or swap it.
#[test]
fn f2418_an_edit_names_the_slots_that_it_changes() {
    let mut song = song(|_| {});
    let [first, second] = [0, 1].map(|track| song.track_id(track).unwrap());
    let clip = |track, scene| Command::CreateSessionMidiClip {
        track,
        scene,
        length_beats: 4.0,
    };
    let changed = |slots: &[(TrackId, usize)]| TakeImpact {
        changed_slots: slots.to_vec(),
        ..NONE
    };
    let edit = [clip(first, 1), clip(second, 0)];
    let impact = song.take_impact(&edit).unwrap();
    assert_eq!(impact, changed(&[(first, 1), (second, 0)]));
    song.apply(song.stamp(), &edit).unwrap();
    // Undo would empty them again, and a move of the track keeps them.
    assert_eq!(
        song.history_take_impact(false).unwrap(),
        Some(impact.clone())
    );
    let moved = [Command::MoveTrack {
        track: second,
        index: 0,
    }];
    assert_eq!(song.take_impact(&moved).unwrap(), NONE);
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.history_take_impact(true).unwrap(), Some(impact));
}

/// A take keeps the clip's settings, but not another clip or another length.
#[test]
fn f2418_a_slot_changes_with_its_clip_or_length_and_not_with_its_settings() {
    let mut song = song(|_| {});
    let track = song.track_id(0).unwrap();
    for scene in [0, 1] {
        let clip = Command::CreateSessionMidiClip {
            track,
            scene,
            length_beats: 4.0,
        };
        song.apply(song.stamp(), &[clip]).unwrap();
    }
    let changed = |command| song.take_impact(&[command]).unwrap().changed_slots;
    let settings = SessionSlotPatch {
        name: Some("Verse".into()),
        color: Some(3),
        ..SessionSlotPatch::default()
    };
    let rename = Command::SetSessionSlot {
        track,
        scene: 0,
        settings,
    };
    assert_eq!(changed(rename), []);
    let longer = Command::SetSessionSlotLength {
        track,
        scene: 0,
        length_beats: 8.0,
    };
    assert_eq!(changed(longer), [(track, 0)]);
    let copy = |move_slot| Command::CopySessionSlot {
        source_track: track,
        source_scene: 1,
        track,
        scene: 0,
        move_slot,
    };
    assert_eq!(changed(copy(false)), [(track, 0)]);
    assert_eq!(changed(copy(true)), [(track, 0), (track, 1)]);
}
