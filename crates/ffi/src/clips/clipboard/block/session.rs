// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Arrangement-to-Session placement follows Nota EngineSessionScenes.cpp.

use super::*;

const MAX_SCENES: i32 = 65_536;

fn prepare_slot(engine: &Engine, landing: &Landing) -> Result<Value, NotaResult> {
    let mut clip = landing.entry.clip.clone();
    let fields = clip.as_object_mut().ok_or(INVALID)?;
    for key in [
        "active",
        "clipSourceId",
        "startBeat",
        "loop",
        "loopTiming",
        "retainedTiming",
    ] {
        fields.remove(key);
    }
    if landing.entry.kind == MIDI {
        return Ok(clip);
    }
    let name = fields.remove("name");
    let sample = source_sample(engine, &clip).ok_or(INVALID)?;
    let length = if clip["warpEnabled"].as_i64().unwrap_or(0) != 0 {
        let a = field(&clip, "warpPlayStart", 0.);
        let b = clip["warpPlayEnd"]
            .as_f64()
            .filter(|end| *end > a)
            .unwrap_or_else(|| field(&clip, "warpBeats", 0.));
        b - a
    } else {
        let (_, frames) = super::super::super::media::region(&clip, sample).ok_or(INVALID)?;
        let pitch = (field(&clip, "pitchSemitones", 0.) / 12.).exp2();
        frames / (f64::from(sample.sample_rate()) * pitch) * engine.bpm() / 60.
    };
    let length = if length.is_finite() && length > 0. {
        length
    } else {
        4.
    };
    let mut slot = json!({"lengthBeats": length, "audio": clip});
    if let Some(name) = name {
        slot["name"] = name;
    }
    Ok(slot)
}

fn to_session(
    engine: &mut Engine,
    block: Block,
    target: i32,
    scene: i32,
) -> Result<i32, NotaResult> {
    let mut by_track = std::collections::BTreeMap::<usize, Vec<Landing>>::new();
    for landing in destinations(engine, block, target) {
        by_track
            .entry(landing.destination)
            .or_default()
            .push(landing);
    }
    let width = by_track.values().map(Vec::len).max().ok_or(INVALID)?;
    let width = i32::try_from(width).map_err(|_| INVALID)?;
    let rows = &engine.document().manifest()["tracks"];
    let mut scene_count = engine.document().manifest()["sceneCount"]
        .as_i64()
        .and_then(|count| i32::try_from(count).ok())
        .unwrap_or(8);
    let first = if scene < 0 {
        let mut first = 0;
        // An occupied scene rules out all launches whose run would include it.
        let occupied = by_track.iter().flat_map(|(&track, landings)| {
            let n = landings.len() as i32;
            items(&rows[track]["sessionSlots"])
                .iter()
                .filter_map(move |slot| {
                    let occupied = if landings[0].entry.kind == MIDI {
                        slot["lengthBeats"]
                            .as_f64()
                            .is_some_and(|length| length > 0.)
                    } else {
                        slot["audio"]["sample"].as_str().is_some()
                    };
                    let scene = i32::try_from(slot["scene"].as_i64()?).ok()?;
                    (occupied && (0..scene_count).contains(&scene))
                        .then_some((scene - n + 1, scene))
                })
        });
        let mut occupied: Vec<_> = occupied.collect();
        occupied.sort_unstable();
        for (start, end) in occupied {
            if start > first {
                break;
            }
            if end >= first {
                first = end + 1;
            }
        }
        first
    } else {
        scene
    };
    let end = first
        .checked_add(width)
        .filter(|end| *end <= MAX_SCENES)
        .ok_or(INVALID)?;
    scene_count = scene_count.max(end);

    let mut manifest = engine.document().manifest().clone();
    let mut samples = BTreeSet::new();
    for (track, mut landings) in by_track {
        landings.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        let row = &mut manifest["tracks"][track];
        for (index, landing) in landings.into_iter().enumerate() {
            let scene = first + index as i32;
            let matches_scene = |row: &Value| row["scene"].as_i64() == Some(i64::from(scene));
            let mut slot = prepare_slot(engine, &landing)?;
            slot["scene"] = json!(scene);
            let slots = array_mut(row, "sessionSlots")?;
            if let Some(old) = slots.iter_mut().find(|row| matches_scene(row)) {
                *old = slot;
            } else {
                slots.push(slot);
            }
            if let Some(flags) = row.get_mut("sessionNoStop").and_then(Value::as_array_mut) {
                flags.retain(|flag| flag.as_i64() != Some(i64::from(scene)));
            }
            samples.extend(landing.entry.sample);
        }
    }

    manifest["sceneCount"] = json!(scene_count);
    engine.edit_document(true, |document| {
        let mut document = std::borrow::Cow::Borrowed(document);
        for path in samples {
            if let Some(granted) = grant_sample(&document, &path)? {
                document = std::borrow::Cow::Owned(granted);
            }
        }
        Ok((
            document.with_manifest(manifest).map_err(|_| INVALID)?,
            first,
        ))
    })
}

/// # Safety
/// Each supplied input array must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_to_session(
    engine: *mut NotaEngine,
    tracks: *const i32,
    clips: *const i32,
    count: i32,
    start_scene: i32,
) -> i32 {
    access(engine, -1, -1, |engine| {
        (|| {
            let (block, _) =
                capture_selection(engine, &unsafe { input(tracks, count) }?, &unsafe {
                    input(clips, count)
                }?)?;
            to_session(engine, block, -1, start_scene)
        })()
        .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clips_block_paste_to_session(
    engine: *mut NotaEngine,
    track: i32,
    start_scene: i32,
) -> i32 {
    access(engine, -1, -1, |engine| {
        let Some(block) = engine.clip_clipboard.block.clone() else {
            return -1;
        };
        to_session(engine, block, track, start_scene).unwrap_or(-1)
    })
}
