// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 accepts edits, Undo and Redo while a Session slot records
// (MainWindow.Commands.cs 52-74). A lane holds its track's ID and lands in that track
// (EngineRecordingAudio.cpp 185-258, EngineRecordingMidi.cpp 230-263). Launch quantum and landing rule
// are read when it lands (EngineSessionSlots.cpp 144-148 and 640-667).

use ndms_session::{Command, SessionLandingRule, SessionSlotPatch, TrackKind};

use super::*;

impl Take {
    fn id(&self, track: usize) -> TrackId {
        session(&self.app).track_id(track).unwrap()
    }

    fn index(&self, track: TrackId) -> usize {
        session(&self.app).track_index(track).unwrap()
    }

    /// Apply an edit, and play until the callback has its graph.
    fn edit(&mut self, action: Action) {
        let before = session(&self.app).stamp();
        self.app.dispatch(action, &self.ctx);
        let after = session(&self.app).stamp();
        let notice = self.app.notice.as_ref().map(|notice| &notice.message);
        assert_ne!(after, before, "{notice:?}");
        self.tick();
        self.step();
        let playing = self.app.playback.recording_test_snapshot();
        assert_eq!(playing.stamp.revision, after.revision);
        assert!(playing.playing);
    }

    fn command(&mut self, command: Command) {
        self.edit(Action::Commands(vec![command]));
    }

    /// Put a new track in front of all others.
    fn insert_track(&mut self) {
        self.command(Command::CreateTrack {
            kind: TrackKind::Audio,
            name: "New".into(),
        });
        let last = manifest(&self.app)["tracks"].as_array().unwrap().len() - 1;
        let track = self.id(last);
        self.command(Command::MoveTrack { track, index: 0 });
    }

    /// Try an edit that this take cannot follow.
    fn refused(&mut self, command: Command) {
        self.refused_action(Action::Commands(vec![command]));
    }

    fn refused_action(&mut self, action: Action) {
        let before = session(&self.app).stamp();
        self.app.dispatch(action, &self.ctx);
        assert_eq!(session(&self.app).stamp(), before);
        assert_eq!(
            self.app.notice.as_ref().unwrap().message,
            "Finish recording before changing the project or transport."
        );
    }
}

/// Gives the MIDI track two clips of one length, "Verse" in the first row and "Chorus" below.
fn verse_and_chorus(take: &mut Take) -> TrackId {
    let track = take.id(MIDI);
    take.command(Command::InsertSessionScene { scene: 1 });
    for (scene, name) in [(0, "Verse"), (1, "Chorus")] {
        take.command(Command::CreateSessionMidiClip {
            track,
            scene,
            length_beats: 4.0,
        });
        take.command(Command::SetSessionSlot {
            track,
            scene,
            settings: SessionSlotPatch {
                name: Some(name.into()),
                ..Default::default()
            },
        });
    }
    track
}

/// Adds a note to the clip in the MIDI track's first row, and tries `action` while it records.
/// Returns that clip's name, whether the take refused, and the clips that got the note.
fn overdub_through(take: &mut Take, action: Action) -> (String, bool, Vec<String>) {
    let clips = |app: &Desktop| {
        let clips = &manifest(app)["tracks"][MIDI]["sessionSlots"];
        clips.as_array().unwrap().clone()
    };
    let name = |clip: &Value| clip["name"].as_str().unwrap().to_owned();
    let first = clips(&take.app).into_iter().find(|clip| clip["scene"] == 0);
    let recorded = name(&first.unwrap());

    let start = take.start(MIDI);
    take.notes = vec![(start + 4_800, false), (start + 9_600, true)];
    take.run_to(start + 12_000);
    let before = session(&take.app).stamp();
    take.app.dispatch(action, &take.ctx);
    let refused = session(&take.app).stamp() == before;
    take.run_to(start + 24_000);
    let track = take.id(MIDI);
    (take.app).recording_action(RecordingAction::StopSlot(track), &take.ctx);
    for _ in 0..200 {
        let recording = &take.app.recording;
        if !recording.slot_take_in_progress() && recording.slot_landings.is_empty() {
            break;
        }
        take.step();
    }

    let noted = clips(&take.app)
        .iter()
        .filter(|clip| !clip["notes"].as_array().unwrap().is_empty())
        .map(name)
        .collect();
    (recorded, refused, noted)
}

fn assert_heard(frames: &[[f32; 2]], span: std::ops::Range<u64>) {
    assert_eq!(frames.len() as u64, span.end - span.start);
    let wrong = (span.zip(frames)).find(|(frame, heard)| **heard != level(*frame));
    assert_eq!(wrong, None);
}

/// Record a slot for about 80,000 frames. Returns what landed, and the audio of an audio slot.
fn record(track: usize, edited: bool) -> (Value, Vec<[f32; 2]>) {
    let mut take = Take::new(json!([]), json!([]));
    let (target, other) = (take.id(track), take.id(1 - track));
    let start = take.start(track);
    take.notes = vec![(start + 4_800, false), (start + 60_000, true)];
    take.run_to(start + 12_000);
    if edited {
        take.insert_track();
        take.command(Command::SetVolume {
            track: target,
            value: 0.5,
        });
        for action in [Action::Undo, Action::Undo, Action::Redo] {
            take.edit(action);
        }
        assert_eq!(take.index(target), track + 1);
        take.command(Command::DeleteTrack { track: other });
    }
    take.run_to(start + 80_000);
    let (before, end) = (manifest(&take.app).clone(), take.input);
    let index = take.index(target);
    take.stop(index);
    assert!(take.app.playback.playing);
    let landed = slot(&take.app, index).clone();
    let frames = if track == AUDIO {
        samples(&take.app, index)
    } else {
        Vec::new()
    };
    if track == AUDIO {
        assert_heard(&frames, start..end);
    }

    // The take is one step above the edits.
    take.app.dispatch(Action::Undo, &take.ctx);
    assert_eq!(manifest(&take.app), &before);
    take.app.dispatch(Action::Redo, &take.ctx);
    assert_eq!(slot(&take.app, index), &landed);
    (landed, frames)
}

#[test]
fn f2418_a_slot_take_keeps_every_frame_and_note_through_edits_undo_and_redo() {
    for track in [AUDIO, MIDI] {
        let (steady, edited) = (record(track, false), record(track, true));
        assert_eq!(steady.1, edited.1);
        let slot = |mut slot: Value| {
            if track == AUDIO {
                slot["audio"]["sample"] = Value::Null;
            }
            slot
        };
        assert_eq!(slot(steady.0), slot(edited.0));
    }
}

#[test]
fn f2418_edits_between_the_landings_of_two_slot_takes_are_undo_steps_of_their_own() {
    let mut take = Take::new(json!([]), json!([]));
    let original = manifest(&take.app).clone();
    let (audio, midi) = (take.id(AUDIO), take.id(MIDI));
    let first = take.start(AUDIO);
    let second = take.start(MIDI);
    take.notes = vec![(second + 4_800, false), (second + 48_000, true)];
    take.run_to(second + 12_000);
    take.insert_track();
    take.run_to(second + 24_000);
    let end = take.input;
    take.stop(1);
    assert_heard(&samples(&take.app, 1), first..end);
    assert!(slot(&take.app, 2).is_null());

    take.command(Command::MoveTrack {
        track: midi,
        index: 0,
    });
    take.run_to(second + 72_000);
    take.stop(0);
    let note = &slot(&take.app, 0)["notes"][0];
    close(note["start"].as_f64().unwrap(), beats(4_800, 120.0));
    close(note["length"].as_f64().unwrap(), beats(43_200, 120.0));

    // The second take, the move, the first take, then the new track in two steps.
    for (audio_slot, midi_slot, midi_index) in [
        (true, false, 0),
        (true, false, 2),
        (false, false, 2),
        (false, false, 1),
        (false, false, 1),
    ] {
        take.app.dispatch(Action::Undo, &take.ctx);
        let filled = |track| !slot(&take.app, take.index(track)).is_null();
        assert_eq!((filled(audio), filled(midi)), (audio_slot, midi_slot));
        assert_eq!(take.index(midi), midi_index);
    }
    assert_eq!(manifest(&take.app), &original);
}

#[test]
fn f2418_a_slot_take_ends_with_its_track_and_leaves_the_others_recording() {
    let mut take = Take::new(json!([]), json!([]));
    let (audio, midi) = (take.id(AUDIO), take.id(MIDI));
    let first = take.start(AUDIO);
    let directory = take.directory(AUDIO);
    let second = take.start(MIDI);
    take.notes = vec![(second + 4_800, false), (second + 48_000, true)];
    take.run_to(second + 24_000);
    let deleted = take.input;
    take.command(Command::DeleteTrack { track: audio });
    for _ in 0..200 {
        if take.app.recording.slot_indicators().count() == 1 {
            break;
        }
        take.step();
    }
    assert!(!take.app.recording.slot_unsettled(audio));
    let kept = ndms_recording::recover(&directory).unwrap();
    assert!(kept.takes()[0].frame_count >= deleted - first);

    take.run_to(second + 72_000);
    take.stop(take.index(midi));
    let landed = slot(&take.app, 0);
    close(landed["notes"][0]["start"].as_f64().unwrap(), 0.2);
    assert!(take.app.playback.playing);
    // Undo brings the track back without a take that nobody landed.
    take.app.dispatch(Action::Undo, &take.ctx);
    take.app.dispatch(Action::Undo, &take.ctx);
    assert_eq!(take.index(audio), AUDIO);
    assert!(slot(&take.app, AUDIO).is_null());
}

#[test]
fn f2418_a_slot_take_rounds_and_follows_by_the_settings_at_its_landing() {
    let mut take = Take::new(json!([]), json!([]));
    let start = take.start(AUDIO);
    take.run_to(start + 12_000);
    take.command(Command::SetSessionLaunchQuant { beats: 4.0 });
    take.command(Command::SetSessionSlotLandingRule {
        track: take.id(AUDIO),
        scene: 0,
        rule: SessionLandingRule::NextScene { quant_beats: 1.0 },
    });
    let follow = |take: &Take| {
        take.app
            .recording
            .live_slot_takes()
            .next()
            .unwrap()
            .plan
            .follow
    };
    assert_eq!(follow(&take).unwrap().quantum, Some(1.0));
    // 2.5 beats are 2 or 3 single beats, but one bar.
    take.run_to(start + 60_000);
    take.stop(AUDIO);
    assert_eq!(slot(&take.app, AUDIO)["lengthBeats"], 4.0);
}

#[test]
fn f2418_a_slot_take_allows_a_clip_in_another_slot_but_not_in_its_own() {
    let mut take = Take::new(json!([]), json!([]));
    let (audio, midi) = (take.id(AUDIO), take.id(MIDI));
    let clip = |track| Command::CreateSessionMidiClip {
        track,
        scene: 0,
        length_beats: 4.0,
    };
    let start = take.start(AUDIO);
    take.run_to(start + 12_000);
    // Another track may take a clip meanwhile.
    take.command(clip(midi));
    take.refused(Command::SetArmed {
        track: audio,
        value: false,
    });
    let end = take.input;
    take.stop(AUDIO);
    assert_heard(&heard(&take.app), start..end);

    take.edit(Action::Undo);
    take.edit(Action::Undo);
    let start = take.start(MIDI);
    take.notes = vec![(start + 4_800, false), (start + 9_600, true)];
    take.run_to(start + 12_000);
    take.refused(clip(midi));
    take.refused(Command::MoveSessionScene { from: 0, to: 0 });
    take.stop(MIDI);
    assert_eq!(slot(&take.app, MIDI)["notes"].as_array().unwrap().len(), 1);
}

/// A scene move in history would put another clip of the same length under the take.
#[test]
fn f2418_a_slot_take_refuses_undo_and_redo_that_move_its_clip() {
    let outcome = [false, true].map(|redo| {
        let mut take = Take::new(json!([]), json!([]));
        verse_and_chorus(&mut take);
        take.command(Command::MoveSessionScene { from: 0, to: 1 });
        if redo {
            take.edit(Action::Undo);
        }
        let step = if redo { Action::Redo } else { Action::Undo };
        overdub_through(&mut take, step)
    });
    let kept = |name: &str| (name.to_owned(), true, vec![name.to_owned()]);
    assert_eq!(outcome, [kept("Chorus"), kept("Verse")]);
}

/// Nor may anything else put a different clip there, or change the length it was planned with.
#[test]
fn f2418_a_slot_take_refuses_edits_that_change_its_clip() {
    let copy = |track, move_slot| Command::CopySessionSlot {
        source_track: track,
        source_scene: 1,
        track,
        scene: 0,
        move_slot,
    };
    let outcome = ["copy", "move", "clear", "length", "undo of a move"].map(|case| {
        let mut take = Take::new(json!([]), json!([]));
        let track = verse_and_chorus(&mut take);
        let commands = |command| Action::Commands(vec![command]);
        let action = match case {
            "copy" => commands(copy(track, false)),
            "move" => commands(copy(track, true)),
            "clear" => commands(Command::ClearSessionSlot { track, scene: 0 }),
            "length" => commands(Command::SetSessionSlotLength {
                track,
                scene: 0,
                length_beats: 8.0,
            }),
            // Undo would bring back the clip that "Chorus" was moved over.
            _ => {
                take.command(copy(track, true));
                Action::Undo
            }
        };
        (case, overdub_through(&mut take, action))
    });
    let kept = |name: &str| (name.to_owned(), true, vec![name.to_owned()]);
    assert_eq!(
        outcome,
        [
            ("copy", kept("Verse")),
            ("move", kept("Verse")),
            ("clear", kept("Verse")),
            ("length", kept("Verse")),
            ("undo of a move", kept("Chorus")),
        ]
    );
}

/// The take's own slot is empty before and after. Only the step knows that its row moved.
#[test]
fn f2418_a_slot_take_refuses_history_that_moves_rows_beside_it() {
    for redo in [false, true] {
        let mut take = Take::new(json!([]), json!([]));
        verse_and_chorus(&mut take);
        take.command(Command::MoveSessionScene { from: 0, to: 1 });
        if redo {
            take.edit(Action::Undo);
        }
        let start = take.start(AUDIO);
        take.run_to(start + 12_000);
        take.refused_action(if redo { Action::Redo } else { Action::Undo });
        take.stop(AUDIO);
    }
}
