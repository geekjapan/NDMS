// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement placement adapted from Nota ClipAi.ApplyStems and AiTools at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_project::{ProjectDocument, StreamedAudio};
use ndms_racks::{RackKind, RackState};
use serde_json::{Value, json};
use std::{borrow::Cow, fs::File, io::Read, path::Path};

use crate::{
    ClipId, ClipKind, EditPreview, ProjectSession, SessionError, SessionNote, Snapshot, Stamp,
    TrackId, TrackKind, track_authoring,
};

pub struct AudioClipAnalysis {
    snapshot: Snapshot,
    stamp: Stamp,
    track: TrackId,
    clip: ClipId,
    index: usize,
}

pub struct AudioAnalysisEdit {
    analysis: AudioClipAnalysis,
    result: AnalysisResult,
    preview: EditPreview,
    receipt: AudioAnalysisReceipt,
}

enum AnalysisResult {
    Midi {
        beats: f64,
        notes: Vec<SessionNote>,
        rack: Option<RackState>,
    },
    Stems([StreamedAudio; 4]),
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
        let clip = self
            .clip_id(track, ClipKind::Audio, index)
            .ok_or(SessionError::InvalidEdit(
                "expected an arrangement audio clip",
            ))?;
        Ok(AudioClipAnalysis {
            snapshot: self.current.clone(),
            stamp: expected,
            track,
            clip,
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
        self.apply(AnalysisResult::Midi { beats, notes, rack })
    }

    pub fn prepare_stems(
        self,
        stems: [StreamedAudio; 4],
    ) -> Result<AudioAnalysisEdit, SessionError> {
        self.apply(AnalysisResult::Stems(stems))
    }

    fn apply(self, result: AnalysisResult) -> Result<AudioAnalysisEdit, SessionError> {
        let (preview, receipt) = self.build(&self.snapshot, self.stamp, self.index, &result)?;
        Ok(AudioAnalysisEdit {
            analysis: self,
            result,
            preview,
            receipt,
        })
    }

    /// Place the result in `target`, where the source clip has the position `index`.
    fn build(
        &self,
        target: &Snapshot,
        stamp: Stamp,
        index: usize,
        result: &AnalysisResult,
    ) -> Result<(EditPreview, AudioAnalysisReceipt), SessionError> {
        match result {
            AnalysisResult::Midi { beats, notes, rack } => {
                self.build_midi(target, stamp, *beats, notes, rack.as_ref())
            }
            AnalysisResult::Stems(stems) => self.build_stems(target, stamp, index, stems),
        }
    }

    fn build_midi(
        &self,
        target: &Snapshot,
        stamp: Stamp,
        beats: f64,
        notes: &[SessionNote],
        rack: Option<&RackState>,
    ) -> Result<(EditPreview, AudioAnalysisReceipt), SessionError> {
        let start = self.clip()["startBeat"].as_f64().unwrap_or(0.0);
        let mut new_track = None;
        let preview = target.build_preview(
            stamp,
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
        let receipt = AudioAnalysisReceipt::Midi {
            track: new_track.expect("created MIDI track"),
            notes: notes.len(),
        };
        Ok((preview, receipt))
    }

    fn build_stems(
        &self,
        target: &Snapshot,
        stamp: Stamp,
        index: usize,
        stems: &[StreamedAudio; 4],
    ) -> Result<(EditPreview, AudioAnalysisReceipt), SessionError> {
        let source = self.clip();
        let mut result = None;
        let preview = target.build_preview(
            stamp,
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
                    .zip(stems)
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
                edit.track_mut(self.track)?["audioClips"][index]["active"] = json!(false);
                result = Some(AudioAnalysisReceipt::Stems {
                    group,
                    tracks: tracks.try_into().expect("four stem tracks"),
                });
                Ok(())
            },
            false,
        )?;
        Ok((preview, result.expect("created stem group")))
    }

    /// Find the source clip in a later revision. Its sound must be the one that was analysed.
    fn unchanged_in(&self, current: &Snapshot) -> Result<usize, SessionError> {
        // AudioClipInfo (ClipCollection.Audio.cs:346-348), apart from the sample.
        const SOUND: [&str; 11] = [
            "startBeat",
            "sourceOffsetFrames",
            "lengthFrames",
            "gain",
            "pitchSemitones",
            "warpEnabled",
            "warpMode",
            "warpBeats",
            "warpPlayStart",
            "warpPlayEnd",
            "reversed",
        ];
        let track = current
            .ids
            .track_index(self.track)
            .ok_or(SessionError::InvalidEdit("the clip's track is gone"))?;
        let changed = SessionError::InvalidEdit("the clip changed while it was analysed");
        let Some(index) = current.ids.0[track]
            .clips(ClipKind::Audio)
            .iter()
            .position(|clip| clip.id == self.clip)
        else {
            return Err(changed);
        };
        let now = &current.document.manifest()["tracks"][track]["audioClips"][index];
        let before = self.clip();
        let same = SOUND.iter().all(|field| before[field] == now[field])
            && same_sample(self.document(), before, &current.document, now)?;
        same.then_some(index).ok_or(changed)
    }
}

/// A save moves the samples of a project into its bundle, so compare the audio behind new names.
fn same_sample(
    before: &ProjectDocument,
    old: &Value,
    now: &ProjectDocument,
    new: &Value,
) -> Result<bool, SessionError> {
    if old["sample"] == new["sample"] {
        return Ok(true);
    }
    let (Some(old), Some(new)) = (old["sample"].as_str(), new["sample"].as_str()) else {
        return Ok(false);
    };
    let (old, new) = (before.resolve_sample(old)?, now.resolve_sample(new)?);
    Ok(old == new || same_bytes(&old, &new)?)
}

fn same_bytes(left: &Path, right: &Path) -> std::io::Result<bool> {
    let (left, right) = (File::open(left)?, File::open(right)?);
    if left.metadata()?.len() != right.metadata()?.len() {
        return Ok(false);
    }
    const BLOCK: u64 = 1 << 20;
    let [mut a, mut b] = [Vec::new(), Vec::new()];
    loop {
        a.clear();
        b.clear();
        (&left).take(BLOCK).read_to_end(&mut a)?;
        (&right).take(BLOCK).read_to_end(&mut b)?;
        if a != b {
            return Ok(false);
        }
        if a.is_empty() {
            return Ok(true);
        }
    }
}

impl AudioAnalysisEdit {
    pub fn receipt(&self) -> AudioAnalysisReceipt {
        self.receipt
    }

    pub fn source(&self) -> (TrackId, usize) {
        (self.analysis.track, self.analysis.index)
    }

    /// Place the result in the project as it is now. Edits made since the analysis started stay.
    /// Stems need the analysed clip unchanged; notes only need the same project.
    pub fn rebase(self, session: &ProjectSession) -> Result<Self, SessionError> {
        let stamp = session.stamp();
        if stamp == self.preview.stamp {
            return Ok(self);
        }
        if stamp.generation != self.analysis.stamp.generation {
            session.check_stamp(self.analysis.stamp)?;
        }
        let index = match self.result {
            AnalysisResult::Midi { .. } => self.analysis.index,
            AnalysisResult::Stems(_) => self.analysis.unchanged_in(&session.current)?,
        };
        let (preview, receipt) =
            self.analysis
                .build(&session.current, stamp, index, &self.result)?;
        Ok(Self {
            preview,
            receipt,
            ..self
        })
    }

    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, SessionError> {
        if let AnalysisResult::Stems(stems) = &self.result {
            for asset in stems {
                asset.check_backing()?;
            }
        }
        session.commit_preview(self.preview)
    }
}
