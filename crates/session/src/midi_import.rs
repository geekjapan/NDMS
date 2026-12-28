// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Arrangement and Session placement follow MainWindow.MidiImport.cs at ea4778c2.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::{
    ClipKind, EditPreview, FactoryKitRecipe, PreparedFactoryKit, ProjectSession, SessionError,
    Snapshot, Stamp, TrackId, edit, session_slots, track_authoring,
};

/// Load a standalone score for a short offline audition with the file's own conductor.
pub fn read_midi_audition(path: &Path) -> Result<ndms_project::ProjectDocument, SessionError> {
    let document = ndms_smf::import_smf(path)?;
    let tracks = document.manifest()["tracks"]
        .as_array()
        .expect("MIDI audition tracks");
    if tracks.len() > 64
        || tracks.iter().any(|track| {
            track["midiClips"][0]["lengthBeats"]
                .as_f64()
                .is_some_and(|beats| beats > 4096.0)
        })
    {
        return Err(SessionError::InvalidEdit(
            "MIDI file exceeds the audition track or beat limit",
        ));
    }
    Ok(document)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MidiImportTarget {
    Arrangement { track: Option<TrackId>, beat: f64 },
    Session { track: TrackId, scene: usize },
}

/// A drop's targets are bound to the revision displayed when it landed.
pub struct MidiImportWork {
    snapshot: Snapshot,
    stamp: Stamp,
    target: MidiImportTarget,
}

pub struct PreparedMidiImport {
    pub track: TrackId,
    preview: EditPreview,
}

impl PreparedMidiImport {
    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, SessionError> {
        session.commit_preview(self.preview)
    }
}

impl ProjectSession {
    pub fn prepare_midi_import(
        &self,
        stamp: Stamp,
        target: MidiImportTarget,
    ) -> Result<MidiImportWork, SessionError> {
        self.check_stamp(stamp)?;
        Ok(MidiImportWork {
            snapshot: self.current.clone(),
            stamp,
            target,
        })
    }
}

impl MidiImportWork {
    /// Read local SMF files away from the UI and prepare a single undoable edit.
    pub fn prepare(self, paths: Vec<PathBuf>) -> Result<PreparedMidiImport, SessionError> {
        let mut first = None;
        let preview = self.snapshot.build_preview(
            self.stamp,
            |candidate| {
                match self.target {
                    MidiImportTarget::Arrangement { track, beat } => {
                        let mut reuse = track
                            .map(|id| candidate.track_index(id))
                            .transpose()?
                            .filter(|index| candidate.clip_track(*index, ClipKind::Midi).is_ok());
                        let mut kit: Option<PreparedFactoryKit> = None;
                        for path in paths {
                            let file = ndms_smf::read_clip_parts(&path)?;
                            edit::validate_number(
                                beat,
                                0.0,
                                100_000_000.0 - file.length_beats,
                                "MIDI import exceeds the supported beat range",
                            )?;
                            let multi = file.parts.len() > 1;
                            for part in file.parts {
                                let index = if let Some(index) = reuse.take() {
                                    index
                                } else {
                                    let index = candidate.ids.0.len();
                                    track_authoring::instrument(
                                        candidate,
                                        if part.drums { 12 } else { 6 },
                                        None,
                                    )?;
                                    let track = candidate.ids.0[index].id;
                                    let track_name = if multi { &part.name } else { &file.name };
                                    edit::validate_name(track_name)?;
                                    candidate.manifest["tracks"][index]["name"] = json!(track_name);
                                    if part.drums {
                                        if kit.is_none() {
                                            let recipe = FactoryKitRecipe::find("kompakt").ok_or(
                                                SessionError::InvalidEdit(
                                                    "default Rhythm kit is unavailable",
                                                ),
                                            )?;
                                            kit = Some(recipe.prepare(|| false)?);
                                        }
                                        kit.as_ref()
                                            .expect("prepared Rhythm kit")
                                            .install(candidate, track)?;
                                    }
                                    index
                                };
                                first.get_or_insert(candidate.ids.0[index].id);
                                let name = if multi {
                                    format!("{} · {}", file.name, part.name)
                                } else {
                                    file.name.clone()
                                };
                                candidate.insert_clip(
                                    index,
                                    ClipKind::Midi,
                                    json!({
                                        "name": name,
                                        "startBeat": beat,
                                        "lengthBeats": file.length_beats,
                                        "active": true,
                                        "notes": part.notes
                                    }),
                                )?;
                            }
                        }
                    }
                    MidiImportTarget::Session { track, scene } => {
                        let path = paths
                            .first()
                            .ok_or(SessionError::InvalidEdit("no MIDI file to import"))?;
                        let file = ndms_smf::read_clip_parts(path)?;
                        let mut notes: Vec<_> =
                            file.parts.into_iter().flat_map(|part| part.notes).collect();
                        notes.sort_by(|left, right| {
                            left["start"]
                                .as_f64()
                                .unwrap_or_default()
                                .total_cmp(&right["start"].as_f64().unwrap_or_default())
                                .then_with(|| left["pitch"].as_u64().cmp(&right["pitch"].as_u64()))
                        });
                        session_slots::import_midi(
                            candidate,
                            track,
                            scene,
                            file.length_beats,
                            notes,
                        )?;
                        first = Some(track);
                    }
                }
                Ok(())
            },
            false,
        )?;
        Ok(PreparedMidiImport {
            preview,
            track: first.ok_or(SessionError::InvalidEdit("no MIDI file to import"))?,
        })
    }
}
