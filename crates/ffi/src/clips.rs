// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// ABI and clip persistence behavior follow Nota ea4778c2.

mod arrangement;
mod clipboard;
mod consolidate;
mod levels;
mod media;
mod occurrence;
#[cfg(test)]
mod range_copy_tests;
mod ranges;
#[cfg(test)]
mod record_over_tests;
#[cfg(test)]
mod take_edge_tests;
mod takes;
#[cfg(test)]
pub(crate) mod tempo_table_tests;
mod warp;
#[cfg(test)]
mod warp_edit_tests;

pub(crate) use arrangement::{reshape_midi_time, slice_clip as slice_arrangement};
pub(crate) use clipboard::Clipboard;
pub(crate) use levels::nota_clip_get_peaks;
pub(crate) use takes::comp_take;

use std::borrow::Cow;
use std::ffi::{CStr, c_char};
use std::mem::size_of;
use std::ptr;

use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::state::Engine;
use crate::transport::placement::warped;
use crate::{NotaClipInfo, NotaEngine, NotaResult, access, change};

const INVALID: NotaResult = NotaResult::InvalidArg;
const AUDIO: &str = "audioClips";
const MIDI: &str = "midiClips";

fn kind(track: &Value) -> Result<&'static str, NotaResult> {
    match track["type"].as_i64().unwrap_or(0) {
        0 => Ok(AUDIO),
        1 => Ok(MIDI),
        _ => Err(INVALID),
    }
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn array_mut<'a>(value: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>, NotaResult> {
    let object = value.as_object_mut().ok_or(INVALID)?;
    object
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or(INVALID)
}

pub(crate) fn effective_region(clip: &Value, total: usize) -> Option<(f64, usize)> {
    let offset = clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0);
    if !offset.is_finite() || offset < 0.0 || offset >= total as f64 {
        return None;
    }
    let remaining = total - offset as usize;
    let length = clip["lengthFrames"]
        .as_u64()
        .and_then(|frames| usize::try_from(frames).ok())
        .filter(|&frames| frames > 0)
        .unwrap_or(remaining)
        .min(remaining);
    Some((offset, length))
}

fn scene(clip: i32) -> Option<i32> {
    (clip <= -2).then(|| -2 - clip)
}

#[derive(Clone, Copy)]
pub(crate) struct ClipAddress {
    pub(crate) track: usize,
    pub(crate) index: usize,
    pub(crate) kind: &'static str,
    pub(crate) slot: bool,
}

impl ClipAddress {
    pub(crate) fn resolve(engine: &Engine, track: i32, clip: i32) -> Result<Self, NotaResult> {
        let track = engine.track_index(track).ok_or(INVALID)?;
        let row = &engine.document().manifest()["tracks"][track];
        let kind = kind(row)?;
        if let Some(scene) = scene(clip) {
            let index = items(&row["sessionSlots"])
                .iter()
                .position(|slot| slot["scene"].as_i64() == Some(i64::from(scene)))
                .ok_or(INVALID)?;
            return Ok(Self {
                track,
                index,
                kind,
                slot: true,
            });
        }
        let index = usize::try_from(clip).map_err(|_| INVALID)?;
        items(&row[kind]).get(index).ok_or(INVALID)?;
        Ok(Self {
            track,
            index,
            kind,
            slot: false,
        })
    }

    pub(crate) fn arrangement(engine: &Engine, track: i32, clip: i32) -> Result<Self, NotaResult> {
        let address = Self::resolve(engine, track, clip)?;
        if address.slot {
            return Err(INVALID);
        }
        Ok(address)
    }

    pub(crate) fn row(self, manifest: &Value) -> &Value {
        &manifest["tracks"][self.track]
    }

    fn slot_property(self) -> &'static str {
        if self.kind == AUDIO { "audio" } else { "midi" }
    }

    pub(crate) fn content(self, manifest: &Value) -> &Value {
        let row = self.row(manifest);
        if self.slot {
            let slot = &row["sessionSlots"][self.index];
            if self.kind == AUDIO {
                &slot[self.slot_property()]
            } else {
                slot
            }
        } else {
            &row[self.kind][self.index]
        }
    }

    pub(crate) fn content_mut(self, manifest: &mut Value) -> Result<&mut Value, NotaResult> {
        let row = &mut manifest["tracks"][self.track];
        if self.slot {
            let slot = &mut row["sessionSlots"][self.index];
            if self.kind == AUDIO {
                return slot
                    .get_mut(self.slot_property())
                    .filter(|clip| clip.is_object())
                    .ok_or(INVALID);
            }
            Ok(slot)
        } else {
            Ok(&mut row[self.kind][self.index])
        }
    }

    pub(crate) fn audio(self) -> Result<Self, NotaResult> {
        if self.kind == AUDIO {
            Ok(self)
        } else {
            Err(INVALID)
        }
    }

    /// The clock that counts this audio clip's source frames. A Session slot and a warped clip
    /// count the tempo at the playhead, not the lane (ClipHelpers.h:28).
    fn source_clock(self, engine: &Engine) -> Result<Cow<'_, TempoMap>, NotaResult> {
        if self.slot || warped(self.get(engine)) {
            return TempoMap::constant(engine.bpm())
                .map(Cow::Owned)
                .map_err(|_| INVALID);
        }
        Ok(Cow::Borrowed(engine.tempo()))
    }

    pub(crate) fn get(self, engine: &Engine) -> &Value {
        self.content(engine.document().manifest())
    }

    fn set(
        self,
        engine: &mut Engine,
        property: &str,
        value: Value,
        checkpoint: bool,
    ) -> Result<(), NotaResult> {
        let edit = |manifest: &mut Value| {
            let clip = self.content_mut(manifest)?;
            clip.as_object_mut()
                .ok_or(INVALID)?
                .insert(property.to_owned(), value);
            Ok(())
        };
        if checkpoint {
            engine.edit_manifest(edit)
        } else {
            engine.edit_live_manifest(edit)
        }
    }
}

/// The clips of an audio track without what plays between two beats.
pub(crate) fn overwrite_audio(
    engine: &crate::state::Engine,
    clips: &[Value],
    from: f64,
    to: f64,
) -> Result<Vec<Value>, NotaResult> {
    arrangement::overwrite(engine, AUDIO, clips, from, to)
}

pub(crate) fn snapshot_info(engine: &Engine, track: i32, clip: i32) -> Option<NotaClipInfo> {
    let address = ClipAddress::resolve(engine, track, clip).ok()?;
    let clip = address.get(engine);
    if address.slot {
        if address.kind != AUDIO {
            return None;
        }
        let path = std::path::Path::new(clip["sample"].as_str()?);
        engine.sample_by_path(path)?;
    }
    let start_beat = field(clip, "startBeat", 0.);
    // Kept timing measures a warped clip. The length of any other is the frames that it plays
    // (clipInfo, TrackLifecycle.cpp:146).
    let mut clip = Cow::Borrowed(clip);
    if clip["warpEnabled"].as_i64().unwrap_or(0) == 0 && clip["loop"].is_null() {
        clip.to_mut()
            .as_object_mut()
            .map(|fields| fields.remove("retainedTiming"));
    }
    let length_beats =
        arrangement::clip_end(engine, address.kind, &clip).map_or(0., |end| end - start_beat);
    Some(NotaClipInfo {
        start_beat,
        length_beats,
        kind: i32::from(address.kind == MIDI),
        active: i32::from(clip["active"].as_bool().unwrap_or(true)),
    })
}

fn valid_output<T>(out: *mut T) -> bool {
    !out.is_null() && out.is_aligned()
}

fn valid_slice<T>(ptr: *const T, count: usize) -> bool {
    !ptr.is_null() && ptr.is_aligned() && count <= isize::MAX as usize / size_of::<T>()
}

fn finite(value: f64) -> Result<f64, NotaResult> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(INVALID)
    }
}

fn field(value: &Value, key: &str, default: f64) -> f64 {
    value[key].as_f64().unwrap_or(default)
}

/// # Safety
/// A non-null name must be a readable NUL-terminated byte string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_set_name(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    name: *const c_char,
) -> NotaResult {
    change(engine, |engine| {
        let address = ClipAddress::resolve(engine, track, clip)?;
        let text = if name.is_null() {
            ""
        } else {
            unsafe { CStr::from_ptr(name) }
                .to_str()
                .map_err(|_| INVALID)?
        };
        if address.slot {
            engine.edit_manifest(|manifest| {
                manifest["tracks"][address.track]["sessionSlots"][address.index]["name"] =
                    json!(text);
                Ok(())
            })
        } else {
            address.set(engine, "name", json!(text), true)
        }
    })
}

/// # Safety
/// A non-null output buffer must hold cap writable bytes when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_get_name(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let manifest = engine.document().manifest();
        let name = ClipAddress::resolve(engine, track, clip)
            .ok()
            .and_then(|address| {
                let value = if address.slot {
                    &address.row(manifest)["sessionSlots"][address.index]
                } else {
                    address.content(manifest)
                };
                value["name"].as_str()
            })
            .unwrap_or_default();
        if !out.is_null() && cap > 0 {
            let copied = name.len().min(cap as usize - 1);
            unsafe {
                ptr::copy_nonoverlapping(name.as_ptr(), out.cast(), copied);
                out.add(copied).write(0);
            }
        }
        i32::try_from(name.len()).unwrap_or(i32::MAX)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_active(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    active: i32,
) -> NotaResult {
    change(engine, |e| {
        ClipAddress::arrangement(e, track, clip)?.set(e, "active", json!(active != 0), true)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_gain(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    gain: f32,
) -> NotaResult {
    change(engine, |e| {
        finite(f64::from(gain))?;
        ClipAddress::resolve(e, track, clip)?
            .audio()?
            .set(e, "gain", json!(gain.max(0.0)), true)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_reverse(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    reverse: i32,
) -> NotaResult {
    change(engine, |e| {
        ClipAddress::resolve(e, track, clip)?
            .audio()?
            .edit_warp(e, |clip| {
                clip["reversed"] = json!(reverse != 0);
                Ok(())
            })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_pitch(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    pitch: f32,
) -> NotaResult {
    change(engine, |e| {
        finite(f64::from(pitch))?;
        ClipAddress::resolve(e, track, clip)?
            .audio()?
            .edit_warp(e, |clip| {
                clip["pitchSemitones"] = json!(pitch);
                Ok(())
            })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_source_id(engine: *mut NotaEngine, track: i32, clip: i32) -> u64 {
    access(engine, 0, 0, |e| {
        ClipAddress::arrangement(e, track, clip)
            .ok()
            .and_then(|a| a.get(e)["clipSourceId"].as_u64())
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_restore_source_id(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    id: u64,
) -> NotaResult {
    change(engine, |e| {
        ClipAddress::arrangement(e, track, clip)?.set(e, "clipSourceId", json!(id), false)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_make_unique(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
) -> NotaResult {
    change(engine, |e| {
        let address = ClipAddress::arrangement(e, track, clip)?;
        e.edit_manifest(|manifest| {
            address
                .content_mut(manifest)?
                .as_object_mut()
                .ok_or(INVALID)?
                .remove("clipSourceId");
            Ok(())
        })
    })
}

/// # Safety
/// Each output must point to a writable, aligned double when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_get_arrangement_loop(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    begin: *mut f64,
    end: *mut f64,
    offset: *mut f64,
) -> i32 {
    if !valid_output(begin) || !valid_output(end) || !valid_output(offset) {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let Ok(address) = ClipAddress::arrangement(e, track, clip) else {
            return 0;
        };
        let region = &address.get(e)["loop"];
        let Some(a) = region["begin"].as_f64() else {
            return 0;
        };
        let Some(b) = region["end"].as_f64() else {
            return 0;
        };
        unsafe {
            begin.write(a);
            end.write(b);
            offset.write(field(region, "offset", 0.0));
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_arrangement_loop(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    begin: f64,
    end: f64,
    offset: f64,
    duration: f64,
    checkpoint: i32,
) -> NotaResult {
    change(engine, |e| {
        if [begin, end, offset, duration]
            .iter()
            .any(|v| !v.is_finite())
            || begin < 0.0
            || end <= begin
            || duration <= 0.0
        {
            return Err(INVALID);
        }
        let a = ClipAddress::arrangement(e, track, clip)?;
        let existing = a.get(e);
        let start = field(existing, "startBeat", 0.0);
        let next_end = finite(start + duration)?;
        if checkpoint != 0 {
            let previous_end = arrangement::clip_end(e, a.kind, existing).ok_or(INVALID)?;
            if next_end > previous_end
                && items(&a.row(e.document().manifest())[a.kind])
                    .iter()
                    .enumerate()
                    .any(|(i, other)| {
                        i != a.index
                            && (previous_end..next_end).contains(&field(other, "startBeat", 0.0))
                    })
            {
                return Err(INVALID);
            }
        }
        let edit = |manifest: &mut Value| {
            let clip = a.content_mut(manifest)?;
            clip["loop"] = json!({ "begin": begin, "end": end, "offset": offset });
            if a.kind == MIDI {
                clip["lengthBeats"] = json!(duration);
            } else {
                clip["loop"]["duration"] = json!(duration);
            }
            Ok(())
        };
        if checkpoint != 0 {
            e.edit_manifest(edit)
        } else {
            e.edit_live_manifest(edit)
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_clear_arrangement_loop(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    checkpoint: i32,
) -> NotaResult {
    change(engine, |e| {
        let a = ClipAddress::arrangement(e, track, clip)?;
        let edit = |manifest: &mut Value| {
            let clip = a.content_mut(manifest)?.as_object_mut().ok_or(INVALID)?;
            clip.remove("loop");
            clip.remove("loopTiming");
            Ok(())
        };
        if checkpoint != 0 {
            e.edit_manifest(edit)
        } else {
            e.edit_live_manifest(edit)
        }
    })
}

/// # Safety
/// Each non-null output must be writable and aligned for its declared type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_audio_loop_timing(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    offset: *mut f64,
    duration: *mut f64,
    fades: *mut i32,
) -> i32 {
    if !valid_output(offset) || !valid_output(duration) || !valid_output(fades) {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let Ok(a) = ClipAddress::arrangement(e, track, clip).and_then(ClipAddress::audio) else {
            return 0;
        };
        let timing = &a.get(e)["loopTiming"];
        let Some(d) = timing["duration"].as_f64() else {
            return 0;
        };
        unsafe {
            offset.write(field(timing, "offset", 0.0));
            duration.write(d);
            fades.write(timing["fades"].as_i64().unwrap_or(0) as i32 & 3);
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_restore_audio_loop_timing(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    offset: f64,
    duration: f64,
    fades: i32,
) -> NotaResult {
    change(engine, |e| {
        let a = ClipAddress::arrangement(e, track, clip)?.audio()?;
        if !offset.is_finite()
            || !duration.is_finite()
            || duration <= 0.0
            || a.get(e)["loop"].is_null()
        {
            return Err(INVALID);
        }
        a.set(
            e,
            "loopTiming",
            json!({"offset": offset, "duration": duration, "fades": fades & 3}),
            false,
        )
    })
}

/// # Safety
/// A non-null output must hold cap writable i32 values when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_clip_ctl_list(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    out: *mut i32,
    cap: i32,
) -> i32 {
    access(engine, 0, 0, |e| {
        let Ok(a) = ClipAddress::resolve(e, track, clip) else {
            return 0;
        };
        if a.kind != MIDI {
            return 0;
        }
        let values = items(&a.get(e)["controllers"])
            .iter()
            .filter_map(|lane| lane["ctl"].as_i64().and_then(|v| i32::try_from(v).ok()));
        let mut n: i32 = 0;
        for id in values {
            if n < cap && valid_output(out) {
                unsafe {
                    out.add(n as usize).write(id);
                }
            }
            n = n.saturating_add(1);
        }
        n
    })
}
