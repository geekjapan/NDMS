// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Consolidation semantics follow ClipRangeOps.cpp at Nota ea4778c2.

use std::{collections::BTreeMap, ops::Range, slice};

use ndms_engine::{Renderer, warp_preparation::ClipTempo};
use ndms_media::Audio;
use serde_json::{Value, json};

use crate::state::Engine;
use crate::{NotaEngine, NotaResult, change};

use super::arrangement::{boundary, clip_end, lane_slice, overwrite};
use super::occurrence::occurrence;
use super::ranges::selected_tracks;
use super::{AUDIO, INVALID, field, items, kind, valid_slice};

const EPSILON: f64 = 1e-6;
const BOUNCE_BLOCK: usize = 4096;
const MAX_BOUNCE_FRAMES: usize = 32 * 1024 * 1024;

struct TrackEdit {
    track: usize,
    kind: &'static str,
    clips: Vec<Value>,
    bounced_asset: Option<usize>,
}

fn active(clip: &Value) -> bool {
    clip["active"].as_bool().unwrap_or(true)
}

fn controller_value(points: &[Value], beat: f64, switch: bool) -> f64 {
    if switch {
        let after = points.partition_point(|point| field(point, "beat", 0.0) <= beat);
        field(&points[after.saturating_sub(1)], "value", 0.0)
    } else {
        field(&boundary(points, beat), "value", 0.0)
    }
}

fn append_controllers(
    destination: &mut BTreeMap<i32, Vec<Value>>,
    clip: &Value,
    origin: f64,
    window: &Range<f64>,
    selection_start: f64,
) {
    for lane in items(&clip["controllers"]) {
        let Some(ctl) = lane["ctl"]
            .as_i64()
            .and_then(|number| i32::try_from(number).ok())
        else {
            continue;
        };
        let points: Vec<_> = items(&lane["beats"])
            .iter()
            .zip(items(&lane["values"]))
            .enumerate()
            .map(|(i, (beat, value))| {
                json!({"beat": beat, "value": value, "curve": lane["curves"][i].as_f64().unwrap_or(0.0)})
            })
            .collect();
        let Some(first) = points.first() else {
            continue;
        };
        let from = window.start - origin;
        let to = window.end - origin;
        let first_at = field(first, "beat", 0.0);
        let switch = (64..=69).contains(&ctl);
        let out = destination.entry(ctl).or_default();
        let base = window.start - selection_start;
        let moving = !switch
            && points.windows(2).any(|pair| {
                field(&pair[0], "beat", 0.0) < to
                    && field(&pair[1], "beat", 0.0) > from
                    && pair[0]["value"] != pair[1]["value"]
            });
        let cropped = lane_slice(&points, from, to);
        if from >= first_at {
            out.push(json!({
                "beat": base,
                "value": controller_value(&points, from, switch),
                "curve": cropped[0]["curve"]
            }));
        }
        for mut point in cropped
            .into_iter()
            .skip(1)
            .take_while(|p| field(p, "beat", 0.0) < to - from)
        {
            point["beat"] = json!(field(&point, "beat", 0.0) + base);
            out.push(point);
        }
        let end_value = controller_value(&points, to, switch);
        if moving {
            out.push(
                json!({"beat": window.end - selection_start, "value": end_value, "curve": 0.0}),
            );
        }
        if (switch || ctl == 128) && to >= first_at && end_value != 0.0 {
            out.push(json!({"beat": window.end - selection_start, "value": 0.0, "curve": 0.0}));
        }
    }
}

fn append_notes(
    output: &mut Vec<Value>,
    clip: &Value,
    selected: &Range<f64>,
    source: Range<f64>,
    offset: f64,
    end: f64,
) {
    let velocity = items(&clip["velocityEnvelope"]);
    for note in items(&clip["notes"]) {
        let start = field(note, "start", 0.0);
        let stop = start + field(note, "length", 0.0);
        if start >= source.end || stop <= source.start {
            continue;
        }
        let on = offset + start.max(source.start);
        let length = (offset + stop).min(end) - on;
        if on < selected.start - EPSILON || on >= selected.end - EPSILON || length <= 0.0 {
            continue;
        }
        let mut result = note.clone();
        result["start"] = json!((on - selected.start).max(0.0));
        result["length"] = json!(length);
        if !velocity.is_empty() {
            let gain = field(&boundary(velocity, start), "value", 1.0) as f32;
            result["velocity"] =
                json!((field(note, "velocity", 0.0) as f32) * gain.clamp(0.0, 1.0));
        }
        output.push(result);
    }
}

fn midi_clip(sources: &[&Value], selected: &Range<f64>, name: &str) -> Value {
    let mut notes = Vec::new();
    let mut controllers = BTreeMap::new();
    let mut volume = Vec::new();
    let has_volume = sources
        .iter()
        .any(|clip| active(clip) && !items(&clip["volumeEnvelope"]).is_empty());
    let mut volume_end = selected.start;
    let unity = |at: f64| json!({"beat": at - selected.start, "value": 1.0, "curve": 0.0});
    for clip in sources.iter().copied().filter(|clip| active(clip)) {
        let start = field(clip, "startBeat", 0.0);
        let length = field(clip, "lengthBeats", 0.0);
        let span = start.max(selected.start)..(start + length).min(selected.end);
        if clip["loop"].is_object() {
            let loop_begin = field(&clip["loop"], "begin", 0.0);
            let period = field(&clip["loop"], "end", 0.0) - loop_begin;
            let offset = field(&clip["loop"], "offset", 0.0);
            let mut cursor = span.start - start;
            while cursor < span.end - start {
                let Some((begin, stop, phase)) = occurrence(cursor, length, period, offset) else {
                    break;
                };
                let source_begin = loop_begin + phase;
                append_notes(
                    &mut notes,
                    clip,
                    selected,
                    source_begin..source_begin + (stop - begin),
                    start + begin - source_begin,
                    span.end.min(start + stop),
                );
                cursor = stop;
            }
        } else {
            append_notes(&mut notes, clip, selected, 0.0..length, start, span.end);
        }
        append_controllers(&mut controllers, clip, start, &span, selected.start);
        let volume_start = span.start.max(volume_end);
        if has_volume && span.end > volume_start {
            if volume_start > volume_end {
                volume.extend([unity(volume_end), unity(volume_start)]);
            }
            let lane = items(&clip["volumeEnvelope"]);
            if lane.is_empty() {
                volume.extend([unity(volume_start), unity(span.end)]);
            } else {
                volume.extend(
                    lane_slice(lane, volume_start - start, span.end - start)
                        .into_iter()
                        .map(|mut point| {
                            point["beat"] =
                                json!(field(&point, "beat", 0.0) + volume_start - selected.start);
                            point
                        }),
                );
            }
            volume_end = span.end;
        }
    }
    if has_volume && volume_end < selected.end {
        volume.extend([unity(volume_end), unity(selected.end)]);
    }
    let controllers: Vec<_> = controllers
        .into_iter()
        .filter(|(_, points)| !points.is_empty())
        .map(|(ctl, mut points)| {
            // Later clips win when they put a point on the preceding clip's release beat.
            points.sort_by(|a, b| field(a, "beat", 0.0).total_cmp(&field(b, "beat", 0.0)));
            let mut unique: Vec<Value> = Vec::with_capacity(points.len());
            for point in points {
                if let Some(previous) = unique.last_mut()
                    && previous["beat"] == point["beat"]
                {
                    *previous = point;
                } else {
                    unique.push(point);
                }
            }
            let column = |name: &str| {
                unique
                    .iter()
                    .map(|point| point[name].clone())
                    .collect::<Vec<_>>()
            };
            json!({
                "ctl": ctl,
                "beats": column("beat"),
                "values": column("value"),
                "curves": column("curve")
            })
        })
        .collect();
    json!({
        "startBeat": selected.start, "lengthBeats": selected.end - selected.start,
        "name": name, "notes": notes, "controllers": controllers, "volumeEnvelope": volume
    })
}

fn bounce(
    engine: &Engine,
    row: &Value,
    sources: &[&Value],
    selected: &Range<f64>,
    name: &str,
) -> Result<(Value, Audio), NotaResult> {
    let doc = engine.document();
    let rate = crate::sample_rate(engine.sample_rate())?;
    let tempo = engine.tempo();
    let origin = tempo.playback_sample_at(selected.start, f64::from(rate));
    let length = (tempo.playback_sample_at(selected.end, f64::from(rate)) - origin)
        .round()
        .max(1.0);
    if !origin.is_finite()
        || origin >= (1_u64 << 53) as f64
        || !length.is_finite()
        || length > MAX_BOUNCE_FRAMES as f64
    {
        return Err(INVALID);
    }
    let length = length as usize;
    let mut pcm = Vec::new();
    pcm.try_reserve_exact(length)
        .map_err(|_| NotaResult::Unknown)?;
    pcm.resize(length, [0.0; 2]);
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["loopOn"] = json!(false);
    manifest["transport"]["metronomeOn"] = json!(false);
    manifest["tracks"] = json!([{"type": 0, "audioClips": sources, "takes": items(&row["takes"])}]);
    // The print hears the tempo that plays, which is the held one during a manual override.
    let playing = engine.playback_document()?;
    let playing = playing.manifest();
    manifest["transport"]["bpm"] = playing["transport"]["bpm"].clone();
    let tempo_lane = items(&playing["master"]["automation"])
        .iter()
        .find(|lane| lane["target"].as_i64() == Some(i64::from(crate::transport::tempo::TARGET)))
        .cloned();
    manifest["master"] = json!({"automation": tempo_lane.into_iter().collect::<Vec<_>>()});
    let projection = doc.with_manifest(manifest).map_err(|_| INVALID)?;
    let mut renderer = Renderer::prepare(&projection, rate).map_err(|_| INVALID)?;
    renderer.seek(origin.round() as u64);
    let mut discarded = [[0.0; 2]; BOUNCE_BLOCK];
    for block in pcm.chunks_mut(BOUNCE_BLOCK) {
        renderer
            .process_offline_track_tap(&mut discarded[..block.len()], 0, block)
            .map_err(|_| NotaResult::Unknown)?;
    }
    let mut clip = json!({"startBeat": selected.start, "lengthFrames": length, "name": name});
    if let Some(warped) = sources
        .iter()
        .find(|clip| active(clip) && clip["warpEnabled"].as_i64().unwrap_or(0) != 0)
    {
        // A ramp needs every node of its table, or the print drifts between its breakpoints.
        let span = if tempo.has_tempo_lane() {
            selected.end - selected.start
        } else {
            length as f64 / f64::from(rate) * tempo.bpm_at(0.0) / 60.0
        };
        let clock = ClipTempo::prepare(tempo).map_err(|_| INVALID)?;
        let mut markers = vec![json!({"src": 0, "beat": 0})];
        markers.extend(
            clock
                .warp_anchors(selected.start, selected.end)
                .map(|(beat, _)| {
                    let src = tempo.playback_sample_at(beat, f64::from(rate)) - origin;
                    json!({"src": src, "beat": beat - selected.start})
                }),
        );
        markers.push(json!({"src": length, "beat": span}));
        clip["warpEnabled"] = json!(1);
        clip["warpMode"] = json!(warped["warpMode"].as_i64().unwrap_or(3));
        clip["warpBeats"] = json!(span);
        clip["warpMarkers"] = json!(markers);
    }
    Ok((
        clip,
        Audio {
            sample_rate: rate,
            frames: pcm,
        },
    ))
}

fn consolidate(
    engine: &mut Engine,
    tracks: &[i32],
    selected: Range<f64>,
) -> Result<(), NotaResult> {
    let mut edits = Vec::new();
    let mut audio = Vec::new();
    let mut placed = Vec::new();
    for track in selected_tracks(engine, tracks) {
        let row = &engine.document().manifest()["tracks"][track];
        let Ok(kind) = kind(row) else { continue };
        let clips = items(&row[kind]);
        let mut sources = Vec::new();
        for clip in clips {
            let end = clip_end(engine, kind, clip).ok_or(INVALID)?;
            if end > selected.start + EPSILON
                && field(clip, "startBeat", 0.0) < selected.end - EPSILON
            {
                sources.push(clip);
            }
        }
        if sources.is_empty() {
            continue;
        }
        sources.sort_by(|a, b| field(a, "startBeat", 0.0).total_cmp(&field(b, "startBeat", 0.0)));
        let name = sources
            .iter()
            .filter_map(|clip| clip["name"].as_str())
            .find(|name| !name.is_empty())
            .unwrap_or("");
        let mut remaining = overwrite(engine, kind, clips, selected.start, selected.end)?;
        let index = i32::try_from(remaining.len()).map_err(|_| INVALID)?;
        let bounced_asset = if kind == AUDIO {
            let (clip, pcm) = bounce(engine, row, &sources, &selected, name)?;
            remaining.push(clip);
            let index = audio.len();
            audio.push((pcm, 2));
            Some(index)
        } else {
            remaining.push(midi_clip(&sources, &selected, name));
            None
        };
        placed.push((engine.track_id(track).ok_or(INVALID)?, index));
        edits.push(TrackEdit {
            track,
            kind,
            clips: remaining,
            bounced_asset,
        });
    }
    if edits.is_empty() {
        return Err(INVALID);
    }
    if audio.is_empty() {
        engine.edit_manifest(|manifest| {
            for edit in edits {
                manifest["tracks"][edit.track][edit.kind] = Value::Array(edit.clips);
            }
            Ok(())
        })?;
    } else {
        engine.edit_with_generated_audios(&audio, |manifest, assets| {
            for mut edit in edits {
                if let Some(asset) = edit.bounced_asset {
                    let clip = edit.clips.last_mut().ok_or(INVALID)?;
                    clip["sample"] = json!(assets[asset].path.to_str().ok_or(INVALID)?);
                }
                manifest["tracks"][edit.track][edit.kind] = Value::Array(edit.clips);
            }
            Ok(())
        })?;
    }
    engine.clip_clipboard.last = placed;
    Ok(())
}

/// # Safety
/// The non-null track list must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_consolidate_range(
    handle: *mut NotaEngine,
    tracks: *const i32,
    count: i32,
    start: f64,
    end: f64,
) -> NotaResult {
    let start = if start.is_finite() {
        start.max(0.0)
    } else {
        return INVALID;
    };
    if count <= 0 || !valid_slice(tracks, count as usize) || !end.is_finite() || end <= start + 1e-9
    {
        return INVALID;
    }
    change(handle, |engine| {
        consolidate(
            engine,
            unsafe { slice::from_raw_parts(tracks, count as usize) },
            start..end,
        )
    })
}

#[cfg(test)]
mod tests {
    use std::{ffi::CString, fs};

    use ndms_project::ProjectDocument;

    use super::*;
    use crate::import::{
        completed_audio, nota_audio_import_close, nota_audio_import_open, nota_audio_import_step,
    };

    fn render_document(document: &ProjectDocument) -> Audio {
        Renderer::prepare(document, 48_000)
            .unwrap()
            .render(24_000, 1024)
            .unwrap()
    }

    #[test]
    fn bounced_warp_uses_the_project_tempo_past_a_rate_change() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("tail.wav");
        let rate = 48_000;
        let mut frames = vec![[0.0; 2]; 28_800];
        frames[19_200..].fill([0.4; 2]);
        Audio {
            sample_rate: rate,
            frames,
        }
        .write_wav(&path)
        .unwrap();

        let mut engine = Engine::new();
        engine.set_mode(true, Some(f64::from(rate))).unwrap();
        engine
            .add_track_with_sample(&path, |asset| {
                Ok(json!({"type":0,"audioClips":[
                    {"sample":asset.path,"lengthFrames":28_800,"startBeat":0.0,
                     "warpEnabled":1,"warpMode":5,"warpBeats":0.8}
                ]}))
            })
            .unwrap();
        engine
            .edit_live_manifest(|manifest| {
                manifest["master"]["automation"] = json!([{
                    "target":crate::transport::tempo::TARGET,
                    "points":[{"beat":0.0,"value":120},{"beat":0.4,"value":60}]
                }]);
                Ok(())
            })
            .unwrap();
        let row = &engine.document().manifest()["tracks"][0];
        let (_, pcm) = bounce(&engine, row, &[&row["audioClips"][0]], &(0.0..0.8), "Tail").unwrap();
        assert!(pcm.frames.len() > 27_000);
        assert!(
            pcm.frames[24_000..26_000]
                .iter()
                .any(|frame| frame[0] > 0.2)
        );
    }

    #[test]
    fn prepared_clip_uses_memory_when_backing_file_is_unavailable_and_saves_portably() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("source.wav");
        let mut frames = vec![[0.0; 2]; 6_000];
        frames[1_000] = [0.5, -0.25];
        Audio {
            sample_rate: 48_000,
            frames,
        }
        .write_wav(&source)
        .unwrap();
        let cpath = CString::new(source.to_str().unwrap()).unwrap();
        let job = unsafe { nota_audio_import_open(cpath.as_ptr()) };
        assert!(!job.is_null() && completed_audio(job).is_none());
        assert!(nota_audio_import_step(job, 64) > 0);
        assert!(completed_audio(job).is_none());
        assert_eq!(nota_audio_import_step(job, 6_000), 0);
        let prepared = completed_audio(job).unwrap();
        nota_audio_import_close(job);
        fs::remove_file(source).unwrap();

        let backing = prepared.path().to_owned();
        let moved = backing.with_file_name("held.wav");
        fs::rename(&backing, &moved).unwrap();

        let mut engine = Engine::new();
        // The bit-exact reference and both source clips are rendered at 48 kHz.
        engine.set_mode(true, Some(48_000.0)).unwrap();
        let track = engine.add_track().unwrap();
        assert_eq!(
            engine.add_prepared_audio_clip(track, prepared.clone(), 0.125),
            Ok(0)
        );
        assert_eq!(
            engine.add_prepared_audio_clip(track, prepared, 0.625),
            Ok(1)
        );
        let pcm = render_document(engine.document());
        assert!(!backing.exists());
        assert_eq!(pcm.frames[4_000], pcm.frames[16_000]);
        assert!((pcm.frames[4_000][0] - 0.353_553_38).abs() <= 1e-6);
        fs::rename(moved, &backing).unwrap();
        engine.undo().unwrap();
        assert_eq!(
            items(&engine.document().manifest()["tracks"][0][AUDIO]).len(),
            1
        );
        engine.redo().unwrap();

        let imported = fixture.path().join("imported.nota");
        ndms_storage::save_as(engine.document(), &imported).unwrap();
        consolidate(&mut engine, &[track], 0.0..1.0).unwrap();
        let bounced = fixture.path().join("consolidated.nota");
        ndms_storage::save_as(engine.document(), &bounced).unwrap();
        assert_eq!(
            items(&engine.document().manifest()["tracks"][0][AUDIO]).len(),
            1
        );
        drop(engine);

        assert!(!backing.exists());
        let imported = ProjectDocument::open(&imported).unwrap();
        let clips = items(&imported.manifest()["tracks"][0][AUDIO]);
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0]["sample"], clips[1]["sample"]);
        assert_eq!(pcm.frames, render_document(&imported).frames);
        let bounced = ProjectDocument::open(&bounced).unwrap();
        let clips = items(&bounced.manifest()["tracks"][0][AUDIO]);
        assert_eq!(clips.len(), 1);
        assert!(clips[0]["sample"].as_str().unwrap().starts_with("samples/"));
        assert_eq!(pcm.frames, render_document(&bounced).frames);
    }
}
