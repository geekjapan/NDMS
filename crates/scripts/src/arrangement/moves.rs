// SPDX-License-Identifier: AGPL-3.0-only
// The clips a script reads after move_clip, which follows Nota's ClipOps::moveClip.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, SessionAudioDuration, TempoMap};
use serde_json::{Value, json};

use super::{Arrangement, Clip, ClipTrack, MAX_CONTROLLER_POINTS, MAX_NOTES, items};

const EDGE: f64 = 1e-6;
const MAX_TEMPO_POINTS: usize = 1024;

/// Where a moved clip was and where it is, for the automation that follows it.
#[derive(Debug, PartialEq)]
pub(crate) struct ClipMove {
    pub(crate) track: u32,
    /// The lifted and the landing range. None when the snapshot cannot tell the clip's length.
    pub(crate) spans: Option<[[f64; 2]; 2]>,
}

/// The part of the project that times natural-rate audio, or None when it is too large.
pub(super) fn capture_clock(manifest: &Value, tempo_overridden: bool) -> Option<Value> {
    let lanes = items(&manifest["master"]["automation"])
        .iter()
        .filter(|lane| !tempo_overridden && lane["target"].as_i64() == Some(6))
        .map(|lane| json!({"target":6,"points":lane["points"]}))
        .collect::<Vec<_>>();
    let points: usize = lanes.iter().map(|lane| items(&lane["points"]).len()).sum();
    (points <= MAX_TEMPO_POINTS).then(|| json!(lanes))
}

fn projection(fields: Value) -> Option<ProjectSession> {
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    for (key, value) in fields.as_object()? {
        manifest[key] = value.clone();
    }
    Some(ProjectSession::new(base.with_manifest(manifest).ok()?))
}

impl Arrangement {
    fn tempo(&self) -> Option<TempoMap> {
        let lanes = self.tempo_lanes.as_ref()?;
        projection(json!({"transport":{"bpm":self.project_bpm?},"master":{"automation":lanes}}))?
            .playback_tempo()
            .ok()
    }

    /// The clips of an audio track after the owner renders `bounds` into one clip, which is
    /// the last one, or None when the range holds no clip (ClipRangeOps.cpp:603-705).
    pub(super) fn consolidated_audio(
        &self,
        track: &ClipTrack,
        bounds: [f64; 2],
    ) -> Result<Option<Vec<Clip>>, &'static str> {
        const UNKNOWN: &str = "audio consolidation needs clip lengths that this snapshot lacks";
        let tempo = self.tempo();
        let seconds = |from: f64, to: f64| {
            let tempo = tempo.as_ref()?;
            Some(tempo.seconds_at(to) - tempo.seconds_at(from))
        };
        let mut sources = Vec::new();
        let mut clips = Vec::new();
        for clip in &track.clips[track.midi_count..] {
            let end = if clip.start_beat >= bounds[1] - EDGE && !clip.keeps_timing {
                None
            } else {
                let end = clip.end(clip.start_beat, tempo.as_ref()).ok_or(UNKNOWN)?;
                (end > bounds[0] + EDGE).then_some(end)
            };
            let Some(end) = end else {
                clips.push(clip.clone());
                continue;
            };
            clips.extend(carve(clip, end, bounds, seconds).ok_or(UNKNOWN)?);
            sources.push(clip);
        }
        if sources.is_empty() {
            return Ok(None);
        }
        sources.sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        // One warped source makes the result follow the tempo.
        let mut warped = false;
        for source in sources.iter().filter(|source| source.active) {
            let duration = source.audio_duration.ok_or(UNKNOWN)?;
            warped |= matches!(duration, SessionAudioDuration::Beats(_));
        }
        let length = bounds[1] - bounds[0];
        let mut merged = Clip::midi(bounds[0], length);
        merged.is_midi = false;
        merged.length_beats = warped.then_some(length);
        merged.audio_duration = Some(if warped {
            SessionAudioDuration::Beats(length)
        } else {
            SessionAudioDuration::Seconds(seconds(bounds[0], bounds[1]).ok_or(UNKNOWN)?)
        });
        // The owner renders the sample, so a slot cannot copy this clip yet.
        merged.slot_fields = None;
        merged.notes = None;
        merged.controllers = None;
        let name = sources.iter().find(|source| !source.name.is_empty());
        merged.name = name.map(|source| source.name.clone()).unwrap_or_default();
        clips.push(merged);
        Ok(Some(clips))
    }

    /// The owner computes the source region. The snapshot keeps the span for later moves.
    pub(super) fn trim_audio(
        &mut self,
        track_id: u32,
        index: usize,
        start: f64,
        length: f64,
    ) -> Result<(), &'static str> {
        let tempo = self.tempo();
        let clip = self.clip_mut(track_id, index)?;
        let delta = start - clip.start_beat;
        if let Some(region) = &mut clip.loop_region {
            region.offset += delta;
            region.duration = Some(length);
        } else {
            clip.slot_fields = None;
            clip.audio_duration = match clip.audio_duration {
                Some(SessionAudioDuration::Beats(_)) => Some(SessionAudioDuration::Beats(length)),
                Some(SessionAudioDuration::Seconds(_)) => tempo.map(|tempo| {
                    SessionAudioDuration::Seconds(
                        tempo.seconds_at(start + length) - tempo.seconds_at(start),
                    )
                }),
                None => None,
            };
        }
        clip.keeps_timing &= delta.abs() < 1e-9;
        clip.start_beat = start;
        Ok(())
    }

    pub(super) fn move_clip(
        &mut self,
        track_id: u32,
        index: usize,
        start: f64,
    ) -> Result<ClipMove, &'static str> {
        let tempo = self.tempo();
        let ends = |clip: &Clip, start: f64| clip.end(start, tempo.as_ref());
        let track = self.tracks.get_mut(&track_id).ok_or("unknown trackId")?;
        track.require_known_clips()?;
        let clip = track
            .clips
            .get(index)
            .ok_or("unknown or unavailable clip index")?;
        let lifted = ends(clip, clip.start_beat).map(|end| [clip.start_beat, end]);
        let landing = ends(clip, start).map(|end| [start, end]);
        let moved = ClipMove {
            track: track_id,
            spans: lifted.zip(landing).map(|(from, to)| [from, to]),
        };
        let row = if clip.is_midi {
            0..track.midi_count
        } else {
            track.midi_count..track.clip_count
        };
        if track.clips.len() != track.clip_count {
            // Clips beyond the snapshot may have been cut, so no later index is certain.
            track.forget_clips();
            return Ok(moved);
        }
        let mut clips = Vec::with_capacity(row.len() + 2);
        for (at, other) in row.clone().zip(&track.clips[row.clone()]) {
            if at == index {
                continue;
            }
            let Some((bounds, end)) = landing.zip(ends(other, other.start_beat)) else {
                track.forget_clips();
                return Ok(moved);
            };
            if end <= bounds[0] + EDGE || other.start_beat >= bounds[1] - EDGE {
                clips.push(other.clone());
            } else if let Some(pieces) = carve(other, end, bounds, |a, b| {
                tempo
                    .as_ref()
                    .map(|tempo| tempo.seconds_at(b) - tempo.seconds_at(a))
            }) {
                clips.extend(pieces);
            } else {
                track.forget_clips();
                return Ok(moved);
            }
        }
        let mut clip = track.clips[index].clone();
        clip.start_beat = start;
        clips.push(clip);
        let count = clips.len();
        track.clips.splice(row.clone(), clips);
        track.clip_count = track.clip_count - row.len() + count;
        if index < track.midi_count {
            track.midi_count = count;
        }
        Ok(moved)
    }
}

impl Clip {
    /// Where the clip ends when it starts at `start`, or None when the snapshot cannot tell.
    fn end(&self, start: f64, tempo: Option<&TempoMap>) -> Option<f64> {
        let length = if self.is_midi {
            self.length_beats?
        } else if let Some(region) = self.loop_region {
            region.duration.or(self.length_beats)?
        } else if self.keeps_timing {
            return None;
        } else {
            match self.audio_duration? {
                SessionAudioDuration::Beats(beats) => beats,
                SessionAudioDuration::Seconds(seconds) => {
                    let tempo = tempo?;
                    tempo.beat_at_seconds(tempo.seconds_at(start) + seconds) - start
                }
            }
        };
        length.is_finite().then_some(start + length)
    }
}

impl ClipTrack {
    /// The indexes of this track's clips are unknown until the owner applies the edits.
    fn forget_clips(&mut self) {
        self.clips.clear();
        self.clips_unknown = true;
    }
}

/// The parts of a clip on both sides of `bounds`, or None when only the owner can tell them.
fn carve(
    clip: &Clip,
    end: f64,
    bounds: [f64; 2],
    seconds: impl Fn(f64, f64) -> Option<f64>,
) -> Option<Vec<Clip>> {
    let sides = [[clip.start_beat, bounds[0]], [bounds[1], end]];
    let sides = sides.into_iter().filter(|[from, to]| to - from > EDGE);
    if clip.is_midi {
        let pieces = carve_midi(clip, end, bounds)?;
        return (pieces.len() == sides.count()).then_some(pieces);
    }
    sides
        .map(|[from, to]| {
            let mut piece = clip.clone();
            piece.start_beat = from;
            // The source region is the owner's to compute, so a slot cannot copy this piece yet.
            piece.slot_fields = None;
            if let Some(region) = &mut piece.loop_region {
                region.offset += from - clip.start_beat;
                region.duration = Some(to - from);
            } else {
                piece.audio_duration = Some(match clip.audio_duration? {
                    SessionAudioDuration::Beats(_) => SessionAudioDuration::Beats(to - from),
                    SessionAudioDuration::Seconds(_) => {
                        SessionAudioDuration::Seconds(seconds(from, to)?)
                    }
                });
            }
            Some(piece)
        })
        .collect()
}

fn carve_midi(clip: &Clip, end: f64, bounds: [f64; 2]) -> Option<Vec<Clip>> {
    let input = clip
        .consolidation_input(end - clip.start_beat, &mut { MAX_NOTES })
        .ok()?;
    let mut session = projection(json!({"tracks":[{"type":1,"midiClips":[input]}]}))?;
    let command = Command::CarveClipRange {
        tracks: vec![session.track_id(0)?],
        bounds,
        cut: false,
        manual_tempo: None,
    };
    session.apply(session.stamp(), &[command]).ok()?;
    let (mut notes, mut controllers, mut timing) = (MAX_NOTES, MAX_CONTROLLER_POINTS, MAX_NOTES);
    items(&session.document().manifest()["tracks"][0]["midiClips"])
        .iter()
        .map(|row| {
            let mut piece = Clip::capture(row, true, &mut notes, &mut controllers, &mut timing);
            if piece.notes.is_none() || piece.controllers.is_none() || piece.timing.is_none() {
                return None;
            }
            piece.active = clip.active;
            piece.slot_fields.clone_from(&clip.slot_fields);
            piece.has_note_playback_data = clip.has_note_playback_data;
            if piece.loop_region.is_some() {
                piece.source = clip.source;
            }
            Some(piece)
        })
        .collect()
}
