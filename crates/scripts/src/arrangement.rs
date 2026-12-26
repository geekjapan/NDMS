// SPDX-License-Identifier: AGPL-3.0-only
// Clip and note tool conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::BTreeMap;

use ndms_session::SessionNote;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::controller::ControllerPoint;
#[cfg(feature = "worker")]
use crate::{controller, wire::Edit};

const MAX_CLIPS: usize = 2048;
const MAX_NOTES: usize = 8192;
const MAX_NOTES_PER_CLIP: usize = 512;
const MAX_CONTROLLER_POINTS: usize = 8192;
const MAX_CONTROLLER_POINTS_PER_CLIP: usize = 512;
const MAX_CONTROLLER_CURVES_PER_CLIP: usize = 130 * 16;

type Controllers = BTreeMap<u16, Vec<ControllerPoint>>;

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Arrangement {
    tracks: BTreeMap<u32, ClipTrack>,
}

#[derive(Default, Deserialize, Serialize)]
struct ClipTrack {
    instrument: bool,
    midi_count: usize,
    clip_count: usize,
    clips: Vec<Clip>,
}

#[derive(Deserialize, Serialize)]
struct Clip {
    start_beat: f64,
    length_beats: Option<f64>,
    name: String,
    is_midi: bool,
    looped: bool,
    source: Option<u64>,
    notes: Option<Vec<SessionNote>>,
    controllers: Option<Controllers>,
}

#[cfg(feature = "worker")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClipInfo<'a> {
    index: usize,
    start_beat: f64,
    length_beats: Option<f64>,
    is_midi: bool,
    name: &'a str,
}

#[cfg(feature = "worker")]
#[derive(Serialize)]
pub(crate) struct ControllerInfo<'a> {
    ctl: u16,
    name: String,
    points: &'a [ControllerPoint],
}

impl Arrangement {
    pub(crate) fn capture<'a>(tracks: impl Iterator<Item = (u32, &'a Value)>) -> Self {
        let mut clip_budget = MAX_CLIPS;
        let mut note_budget = MAX_NOTES;
        let mut controller_budget = MAX_CONTROLLER_POINTS;
        let tracks = tracks
            .map(|(id, track)| {
                let midi = items(&track["midiClips"]);
                let audio = items(&track["audioClips"]);
                let clip_count = midi.len() + audio.len();
                let clips = midi
                    .iter()
                    .map(|clip| (true, clip))
                    .chain(audio.iter().map(|clip| (false, clip)))
                    .take(clip_budget)
                    .map(|(is_midi, clip)| {
                        clip_budget -= 1;
                        let rows = items(&clip["notes"]);
                        let notes = if is_midi && rows.len() <= note_budget.min(MAX_NOTES_PER_CLIP)
                        {
                            note_budget -= rows.len();
                            rows.iter()
                                .map(|row| {
                                    Some(SessionNote {
                                        pitch: u8::try_from(row["pitch"].as_u64()?).ok()?,
                                        start: row["start"].as_f64()?,
                                        length: row["length"].as_f64()?,
                                        velocity: row["velocity"].as_f64()?,
                                        articulation: row["articulation"]
                                            .as_u64()
                                            .and_then(|id| u32::try_from(id).ok())
                                            .unwrap_or(0),
                                    })
                                })
                                .collect()
                        } else {
                            None
                        };
                        Clip {
                            start_beat: clip["startBeat"].as_f64().unwrap_or(0.),
                            length_beats: if is_midi {
                                clip["lengthBeats"].as_f64()
                            } else {
                                clip["warpBeats"].as_f64().filter(|length| *length > 0.)
                            },
                            name: clip["name"]
                                .as_str()
                                .unwrap_or_default()
                                .chars()
                                .take(256)
                                .collect(),
                            is_midi,
                            looped: !clip["loop"].is_null(),
                            source: clip["clipSourceId"].as_u64().filter(|id| *id != 0),
                            notes,
                            controllers: if is_midi {
                                capture_controllers(&clip["controllers"], &mut controller_budget)
                            } else {
                                None
                            },
                        }
                    })
                    .collect();
                (
                    id,
                    ClipTrack {
                        instrument: track["type"].as_u64() == Some(1),
                        midi_count: midi.len(),
                        clip_count,
                        clips,
                    },
                )
            })
            .collect();
        Self { tracks }
    }
}

#[cfg(feature = "worker")]
impl Arrangement {
    pub(crate) fn add_track(&mut self, id: u32) {
        self.tracks.insert(id, ClipTrack::default());
    }

    pub(crate) fn clips(&self, track_id: u32) -> Result<Vec<ClipInfo<'_>>, &'static str> {
        let track = self.tracks.get(&track_id).ok_or("unknown trackId")?;
        if track.clips.len() != track.clip_count {
            return Err("clip overview exceeds its size limit");
        }
        Ok(track
            .clips
            .iter()
            .enumerate()
            .map(|(index, clip)| ClipInfo {
                index,
                start_beat: clip.start_beat,
                length_beats: clip.length_beats,
                is_midi: clip.is_midi,
                name: &clip.name,
            })
            .collect())
    }

    pub(crate) fn notes(
        &self,
        track_id: u32,
        clip_index: usize,
    ) -> Result<&[SessionNote], &'static str> {
        let Some(track) = self.tracks.get(&track_id) else {
            return Ok(&[]);
        };
        if clip_index >= track.midi_count {
            return Ok(&[]);
        }
        track
            .clips
            .get(clip_index)
            .and_then(|clip| clip.notes.as_deref())
            .ok_or("clip notes are unavailable within the script snapshot limit")
    }

    pub(crate) fn controllers(
        &self,
        track_id: u32,
        clip_index: usize,
    ) -> Result<Vec<ControllerInfo<'_>>, &'static str> {
        let Some(track) = self.tracks.get(&track_id) else {
            return Ok(Vec::new());
        };
        if clip_index >= track.midi_count {
            return Ok(Vec::new());
        }
        let curves = track
            .clips
            .get(clip_index)
            .and_then(|clip| clip.controllers.as_ref())
            .ok_or("clip controllers are unavailable within the script snapshot limit")?;
        Ok(curves
            .iter()
            .map(|(&ctl, points)| ControllerInfo {
                ctl,
                name: controller::name(ctl),
                points,
            })
            .collect())
    }

    pub(crate) fn stage(&mut self, edit: &Edit) -> Result<Option<usize>, &'static str> {
        match edit {
            Edit::AddMidiClip {
                track_id,
                start_beat,
                length_beats,
            } => {
                let track = self.tracks.get_mut(track_id).ok_or("unknown trackId")?;
                if !track.instrument {
                    return Err("MIDI clips require an instrument track");
                }
                let index = track.midi_count;
                if track.clips.len() != track.clip_count {
                    return Err("clip overview exceeds its size limit");
                }
                track.clips.insert(
                    index,
                    Clip {
                        start_beat: start_beat.max(0.),
                        length_beats: Some(length_beats.max(0.25)),
                        name: String::new(),
                        is_midi: true,
                        looped: false,
                        source: None,
                        notes: Some(Vec::new()),
                        controllers: Some(BTreeMap::new()),
                    },
                );
                track.midi_count += 1;
                track.clip_count += 1;
                Ok(Some(index))
            }
            Edit::AddNotes {
                track_id,
                clip_index,
                notes,
            } => {
                let clip = self.clip_mut(*track_id, *clip_index)?;
                if !clip.is_midi {
                    return Err("notes require a MIDI clip");
                }
                clip.append(notes);
                if let Some(source) = clip.source {
                    for (&id, track) in &mut self.tracks {
                        for (index, peer) in track.clips.iter_mut().enumerate() {
                            if (id, index) != (*track_id, *clip_index)
                                && peer.is_midi
                                && peer.source == Some(source)
                            {
                                peer.append(notes);
                            }
                        }
                    }
                }
                Ok(None)
            }
            Edit::SetClipController {
                track_id,
                clip_index,
                ctl,
                points,
            } => {
                let (ctl, points) = controller::replacement(ctl, points)?;
                let clip = self.clip_mut(*track_id, *clip_index)?;
                if !clip.is_midi {
                    return Err("controllers require a MIDI clip");
                }
                let curves = clip
                    .controllers
                    .as_mut()
                    .ok_or("clip controllers are unavailable within the script snapshot limit")?;
                let kept: usize = curves
                    .iter()
                    .filter(|&(&key, _)| key != ctl)
                    .map(|(_, points)| points.len())
                    .sum();
                if kept + points.len() > MAX_CONTROLLER_POINTS_PER_CLIP {
                    return Err("clip controllers exceed the script snapshot limit");
                }
                if points.is_empty() {
                    curves.remove(&ctl);
                } else {
                    curves.insert(ctl, points);
                }
                Ok(None)
            }
            Edit::MoveClip {
                track_id,
                clip_index,
                new_start_beat,
            } => {
                self.clip_mut(*track_id, *clip_index)?.start_beat = new_start_beat.max(0.);
                Ok(None)
            }
            Edit::TrimClip {
                track_id,
                clip_index,
                new_start_beat,
                new_length_beats,
            } => {
                let clip = self.clip_mut(*track_id, *clip_index)?;
                if !clip.is_midi {
                    return Err("trimming by beat requires a MIDI clip");
                }
                let start = new_start_beat.max(0.);
                let offset = start - clip.start_beat;
                // Session trim detaches unlooped source data; looped clips shift the loop offset.
                if offset != 0. && !clip.looped {
                    clip.source = None;
                    if let Some(notes) = &mut clip.notes {
                        for note in notes {
                            note.start -= offset;
                        }
                    }
                    if let Some(curves) = &mut clip.controllers {
                        for point in curves.values_mut().flatten() {
                            point.beat -= offset;
                            if !point.beat.is_finite() {
                                return Err("trim would overflow a controller beat");
                            }
                        }
                    }
                }
                clip.start_beat = start;
                clip.length_beats = Some(new_length_beats.max(0.25));
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    fn clip_mut(&mut self, track_id: u32, clip_index: usize) -> Result<&mut Clip, &'static str> {
        self.tracks
            .get_mut(&track_id)
            .and_then(|track| track.clips.get_mut(clip_index))
            .ok_or("unknown or unavailable clip index")
    }
}

#[cfg(feature = "worker")]
impl Clip {
    fn append(&mut self, added: &[SessionNote]) {
        if let Some(notes) = &mut self.notes {
            if notes.len() + added.len() <= MAX_NOTES_PER_CLIP {
                notes.extend_from_slice(added);
            } else {
                self.notes = None;
            }
        }
    }
}

fn capture_controllers(value: &Value, budget: &mut usize) -> Option<Controllers> {
    let mut result = BTreeMap::new();
    if value.is_null() {
        return Some(result);
    }
    let curves = value.as_array()?;
    if curves.len() > MAX_CONTROLLER_CURVES_PER_CLIP {
        return None;
    }
    let mut points_left = (*budget).min(MAX_CONTROLLER_POINTS_PER_CLIP);
    for curve in curves {
        if !curve["channel"].is_null() && !matches!(curve["channel"].as_u64(), Some(0 | 1)) {
            continue;
        }
        let id = u16::try_from(curve["ctl"].as_u64()?)
            .ok()
            .filter(|id| *id <= 129)?;
        let beats = curve["beats"].as_array()?;
        let values = curve["values"].as_array()?;
        if beats.len() != values.len() || beats.len() > points_left {
            return None;
        }
        points_left -= beats.len();
        if beats.is_empty() {
            continue;
        }
        let points: Vec<_> = beats
            .iter()
            .zip(values)
            .map(|(beat, value)| {
                let value = value.as_f64()? as f32;
                value.is_finite().then_some(ControllerPoint {
                    beat: beat.as_f64()?,
                    value,
                })
            })
            .collect::<Option<_>>()?;
        if result.insert(id, points).is_some() {
            return None;
        }
    }
    *budget -= result.values().map(Vec::len).sum::<usize>();
    Some(result)
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
