// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{self, BufRead};
use std::path::Path;
use std::time::Instant;

use ndms_history::{checkout_version, read_history};
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const NOTES: usize = 1000;
const VERSIONS: usize = 100;
type NoteRows = Vec<(u64, f64, f64, f64)>;

fn raw_note_view(session: &ProjectSession) -> NoteRows {
    session.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| {
            (
                note["pitch"].as_u64().unwrap(),
                note["start"].as_f64().unwrap(),
                note["length"].as_f64().unwrap(),
                note["velocity"].as_f64().unwrap(),
            )
        })
        .collect()
}

#[cfg(feature = "raw-note-view")]
use raw_note_view as note_view;

#[cfg(not(feature = "raw-note-view"))]
fn note_view(session: &ProjectSession) -> NoteRows {
    session
        .document()
        .arrangement_midi_note_values(0, 0)
        .unwrap()
        .map(|note| {
            (
                u64::try_from(note.pitch.unwrap()).unwrap(),
                note.start.unwrap(),
                note.length.unwrap(),
                note.velocity.unwrap(),
            )
        })
        .collect()
}

fn verify_notes(notes: &[(u64, f64, f64, f64)], offset: f64) {
    assert_eq!(notes.len(), NOTES);
    for (index, note) in notes.iter().enumerate() {
        assert_eq!(
            *note,
            (
                48 + index as u64 % 24,
                index as f64 / 8.0 + offset,
                0.0625,
                0.5
            )
        );
    }
}

fn main() -> Result<()> {
    let mut prepared = None;
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let path = |name| Path::new(request[name].as_str().unwrap());
        let op = request["op"].as_str().unwrap();
        let response = match op {
            "ping" => {
                let start = Instant::now();
                json!({"timer_ns":start.elapsed().as_nanos()})
            }
            "prepare_edit" => {
                prepared = Some(ProjectSession::new(ProjectDocument::open(path("base"))?));
                json!({"ready":true})
            }
            "edit" | "edit_raw" => {
                let read_notes: fn(&ProjectSession) -> NoteRows = match op {
                    "edit_raw" => raw_note_view,
                    _ => note_view,
                };
                let mut session = prepared.take().expect("prepare_edit is required");
                let track = session.track_id(0).unwrap();
                let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
                let t = Instant::now();
                #[cfg(not(feature = "raw-note-view"))]
                let commands = {
                    let ids = session.note_ids(clip).unwrap();
                    let moves = read_notes(&session)
                        .into_iter()
                        .enumerate()
                        .map(|(index, (_, start, _, _))| (ids[index], start + 1.0))
                        .collect();
                    [Command::MoveNotes { moves }]
                };
                #[cfg(feature = "raw-note-view")]
                let commands: Vec<_> = read_notes(&session)
                    .into_iter()
                    .enumerate()
                    .map(|(index, (_, start, _, _))| Command::MoveNote {
                        note: session.note_id(clip, index).unwrap(),
                        start: start + 1.0,
                    })
                    .collect();
                let prepare_ns = t.elapsed().as_nanos();
                let t = Instant::now();
                session.apply(session.stamp(), &commands)?;
                let commit_ns = t.elapsed().as_nanos();
                let read_back: fn(&ProjectSession) -> NoteRows =
                    if request["raw_after_edit"] == true {
                        raw_note_view
                    } else {
                        read_notes
                    };
                let t = Instant::now();
                let moved = read_back(&session);
                let moved_state_ns = t.elapsed().as_nanos();
                verify_notes(&moved, 1.0);
                drop(moved);
                let t = Instant::now();
                session.undo(session.stamp())?;
                let restored = read_back(&session);
                let undo_state_ns = t.elapsed().as_nanos();
                verify_notes(&restored, 0.0);
                assert!(!session.can_undo() && session.can_redo());
                json!({"prepare_ns":prepare_ns,"commit_ns":commit_ns,"moved_state_ns":moved_state_ns,"undo_state_ns":undo_state_ns,"verified":NOTES})
            }
            "prepare_save" => {
                let file = path("wav");
                let doc = ProjectDocument::open_with_roots(
                    path("base"),
                    &[file.parent().unwrap().to_owned()],
                )?;
                let mut session = ProjectSession::new(doc);
                let track = session.track_id(1).unwrap();
                session.apply(
                    session.stamp(),
                    &[Command::CreateAudioClip {
                        track,
                        start_beat: 0.0,
                        sample: file.to_str().unwrap().to_owned(),
                    }],
                )?;
                prepared = Some(session);
                json!({"ready":true})
            }
            "save" => {
                let session = prepared.take().expect("prepare_save is required");
                let t = Instant::now();
                ndms_storage::save_as(session.document(), path("out"))?;
                json!({"save_ns":t.elapsed().as_nanos()})
            }
            "history" => {
                let t = Instant::now();
                let graph = read_history(path("history"))?;
                let list_ns = t.elapsed().as_nanos();
                assert_eq!(graph.versions.len(), VERSIONS);
                assert_eq!(graph.head.as_ref(), Some(&graph.versions[99].id));
                let selected = &graph.versions[37];
                assert_eq!(selected.parent.as_ref(), Some(&graph.versions[36].id));
                assert_eq!(selected.note.as_deref(), Some("version-037"));
                let t = Instant::now();
                let document = checkout_version(path("history"), &selected.id, path("out"))?;
                let checkout_ns = t.elapsed().as_nanos();
                let t = Instant::now();
                let session = ProjectSession::new(document);
                let editable_ns = t.elapsed().as_nanos();
                verify_notes(&raw_note_view(&session), 0.0);
                assert_eq!(session.document().manifest()["transport"]["bpm"], 157);
                json!({"list_ns":list_ns,"checkout_ns":checkout_ns,"editable_ns":editable_ns,
                    "restore_ns":checkout_ns+editable_ns,"selected":selected.id})
            }
            _ => panic!("unknown request"),
        };
        println!("{response}");
    }
    Ok(())
}
