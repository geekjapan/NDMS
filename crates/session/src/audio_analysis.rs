// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement placement adapted from Nota ClipAi.ApplyStems and AiTools at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_project::{ProjectDocument, StreamedAudio};
use ndms_racks::{RackKind, RackState};
use serde_json::json;
use std::borrow::Cow;

use crate::{
    ClipKind, EditPreview, ProjectSession, SessionError, SessionNote, Snapshot, Stamp, TrackId,
    TrackKind, track_authoring,
};

pub struct AudioClipAnalysis {
    snapshot: Snapshot,
    stamp: Stamp,
    track: TrackId,
    index: usize,
}

pub struct AudioAnalysisEdit {
    preview: EditPreview,
    source: (TrackId, usize),
    receipt: AudioAnalysisReceipt,
    stems: Option<[StreamedAudio; 4]>,
}

#[derive(Clone, Copy)]
pub enum AudioAnalysisReceipt {
    Midi {
        track: TrackId,
        notes: usize,
    },
    Stems {
        group: TrackId,
        tracks: [TrackId; 4],
    },
}

impl ProjectSession {
    pub fn prepare_audio_clip_analysis(
        &self,
        expected: Stamp,
        track: TrackId,
        index: usize,
    ) -> Result<AudioClipAnalysis, SessionError> {
        self.check_stamp(expected)?;
        if self.clip_id(track, ClipKind::Audio, index).is_none() {
            return Err(SessionError::InvalidEdit(
                "expected an arrangement audio clip",
            ));
        }
        Ok(AudioClipAnalysis {
            snapshot: self.current.clone(),
            stamp: expected,
            track,
            index,
        })
    }
}

impl AudioClipAnalysis {
    pub fn document(&self) -> &ProjectDocument {
        &self.snapshot.document
    }

    pub fn clip(&self) -> &serde_json::Value {
        let index = self
            .snapshot
            .ids
            .track_index(self.track)
            .expect("validated track");
        &self.document().manifest()["tracks"][index]["audioClips"][self.index]
    }

    pub fn prepare_midi(
        self,
        beats: f64,
        notes: Vec<SessionNote>,
    ) -> Result<AudioAnalysisEdit, SessionError> {
        self.prepare_midi_track(beats, notes, None)
    }

    pub fn prepare_drum_midi(
        self,
        beats: f64,
        notes: Vec<SessionNote>,
        rack: RackState,
    ) -> Result<AudioAnalysisEdit, SessionError> {
        if rack.kind != RackKind::Drum || rack.chains.is_empty() {
            return Err(SessionError::InvalidEdit("expected a populated Drum Rack"));
        }
        self.prepare_midi_track(beats, notes, Some(rack))
    }

    fn prepare_midi_track(
        self,
        beats: f64,
        notes: Vec<SessionNote>,
        rack: Option<RackState>,
    ) -> Result<AudioAnalysisEdit, SessionError> {
        if notes.is_empty() || !beats.is_finite() || beats <= 0.0 {
            return Err(SessionError::InvalidEdit(
                "expected notes within a positive clip length",
            ));
        }
        let start = self.clip()["startBeat"].as_f64().unwrap_or(0.0);
        let count = notes.len();
        let mut new_track = None;
        let preview = self.snapshot.build_preview(
            self.stamp,
            |edit| {
                track_authoring::instrument(edit, if rack.is_some() { 4 } else { 6 }, None)?;
                let index = edit.ids.0.len() - 1;
                let track = edit.ids.0[index].id;
                new_track = Some(track);
                if let Some(rack) = rack {
                    let reference = edit.stage_tracked_state(&rack.encode()?)?;
                    edit.track_mut(track)?["instrument"]["state"] = json!(reference);
                }
                edit.insert_clip(
                    index,
                    ClipKind::Midi,
                    json!({
                        "startBeat": start,
                        "lengthBeats": beats.max(0.25),
                        "active": true,
                        "notes": notes,
                    }),
                )
            },
            false,
        )?;
        Ok(AudioAnalysisEdit {
            preview,
            source: (self.track, self.index),
            receipt: AudioAnalysisReceipt::Midi {
                track: new_track.expect("created MIDI track"),
                notes: count,
            },
            stems: None,
        })
    }

    pub fn prepare_stems(
        self,
        stems: [StreamedAudio; 4],
    ) -> Result<AudioAnalysisEdit, SessionError> {
        let source = self.clip();
        let mut result = None;
        let preview = self.snapshot.build_preview(
            self.stamp,
            |edit| {
                let mut tracks = Vec::with_capacity(stems.len());
                let source_track = edit.track_index(self.track)?;
                let source_name = source["name"]
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .or_else(|| edit.manifest["tracks"][source_track]["name"].as_str())
                    .unwrap_or("Audio")
                    .to_owned();
                for (index, (name, asset)) in ["Drums", "Bass", "Other", "Vocals"]
                    .into_iter()
                    .zip(&stems)
                    .enumerate()
                {
                    asset.check_backing()?;
                    edit.document =
                        Cow::Owned(edit.document.with_staged_streamed_audio(asset.clone()));
                    edit.create_track(TrackKind::Audio, name)?;
                    let track = edit.ids.0.last().expect("created stem track").id;
                    edit.insert_track_at(track, source_track + 1 + index)?;
                    let mut clip = source.clone();
                    let data = clip
                        .as_object_mut()
                        .ok_or(SessionError::MalformedField("audioClips"))?;
                    data.remove("clipSourceId");
                    data.remove("takeId");
                    data.remove("source");
                    clip["sample"] = json!(asset.path());
                    clip["name"] = json!(format!("{source_name} {name}"));
                    clip["active"] = json!(true);
                    let position = edit.track_index(track)?;
                    edit.insert_clip(position, ClipKind::Audio, clip)?;
                    tracks.push(track);
                }
                let parent = edit.manifest["tracks"][source_track]["groupId"]
                    .as_i64()
                    .unwrap_or(-1);
                for &track in &tracks {
                    edit.track_mut(track)?["groupId"] = json!(parent);
                }
                track_authoring::group(edit, &tracks)?;
                let group = edit.ids.0[source_track + 1].id;
                edit.track_mut(group)?["name"] = json!(format!("{source_name} Stems"));
                edit.track_mut(self.track)?["audioClips"][self.index]["active"] = json!(false);
                result = Some(AudioAnalysisReceipt::Stems {
                    group,
                    tracks: tracks.try_into().expect("four stem tracks"),
                });
                Ok(())
            },
            false,
        )?;
        Ok(AudioAnalysisEdit {
            preview,
            source: (self.track, self.index),
            receipt: result.expect("created stem group"),
            stems: Some(stems),
        })
    }
}

impl AudioAnalysisEdit {
    pub fn receipt(&self) -> AudioAnalysisReceipt {
        self.receipt
    }

    pub fn source(&self) -> (TrackId, usize) {
        self.source
    }

    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, SessionError> {
        if let Some(stems) = &self.stems {
            for asset in stems {
                asset.check_backing()?;
            }
        }
        session.commit_preview(self.preview)
    }
}
