// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Rack grouping follows EngineRackGrouping.cpp.

use ndms_media::Audio;
use ndms_racks::{Chain, Child, EmbeddedSample, Payload, RackKind, RackState};

use super::paths::{self, Address};
use super::*;
use crate::{NotaEngine, access, rack::read_rack};

#[derive(Clone, Copy)]
struct Run {
    first: usize,
    count: usize,
}

impl Run {
    fn checked(first: i32, count: i32, total: usize) -> Option<Self> {
        if count <= 0 {
            return Some(Self { first: 0, count: 0 });
        }
        let first = usize::try_from(first).ok()?;
        let count = count as usize;
        (first.checked_add(count)? <= total).then_some(Self { first, count })
    }

    fn end(self) -> usize {
        self.first + self.count
    }
    fn contains(self, index: usize) -> bool {
        (self.first..self.end()).contains(&index)
    }
}

fn child(document: &ProjectDocument, row: &Value, family: Family) -> Result<Child, NotaResult> {
    let kind = read_i32(
        row,
        if family == Family::Effect {
            "builtinKind"
        } else {
            "kind"
        },
        0,
    );
    let blob = raw_state(document, row)?;
    let payload = if family == Family::Instrument && kind == 4 {
        Payload::Rack(Box::new(if blob.is_empty() {
            RackState::empty(RackKind::Drum)
        } else {
            RackState::decode(RackKind::Drum, &blob).map_err(|_| INVALID)?
        }))
    } else {
        Payload::Bytes(blob)
    };
    let params = list(row, "params")
        .iter()
        .map(|value| {
            value
                .as_f64()
                .map(|value| value as f32)
                .filter(|value| value.is_finite())
                .ok_or(INVALID)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let preview = if let Some(reference) = row["preview"].as_str().filter(|value| !value.is_empty())
    {
        raw_state(document, &json!({"state":reference}))?
    } else {
        Vec::new()
    };
    Ok(Child {
        kind,
        plugin_id: row["pluginId"].as_str().unwrap_or_default().to_owned(),
        bypassed: row["bypassed"].as_bool().unwrap_or(false),
        params,
        payload,
        preview,
    })
}

fn sampler(document: &ProjectDocument, row: &Value) -> Result<EmbeddedSample, NotaResult> {
    let mut sample = EmbeddedSample {
        root: read_i32(row, "rootNote", 60),
        loop_enabled: row["loop"].as_bool().unwrap_or(false),
        channels: 0,
        frames: 0,
        sample_rate: 0.0,
        samples: Vec::new(),
    };
    if let Some(reference) = row["sample"].as_str().filter(|sample| !sample.is_empty()) {
        let path = document.resolve_sample(reference).map_err(|_| INVALID)?;
        let (audio, channels) = Audio::read_with_channels(&path).map_err(|_| INVALID)?;
        if channels > 2 {
            return Err(INVALID);
        }
        sample.channels = i32::from(channels);
        sample.frames = audio.frames.len() as i64;
        sample.sample_rate = f64::from(audio.sample_rate);
        sample.samples = audio
            .frames
            .iter()
            .flat_map(|frame| &frame[..usize::from(channels)])
            .copied()
            .collect();
    }
    Ok(sample)
}

fn remap_group(
    address: Address,
    grouped: Address,
    instrument: bool,
    midi: Run,
    fx: Run,
) -> Option<Address> {
    let mut addr = address;
    if instrument && addr.family == Family::Instrument {
        if addr.chain.is_some() {
            return Some(Address { index: 1, ..addr });
        }
        return Some(Address {
            chain: Some(0),
            slot: -1,
            ..grouped
        });
    }
    let run = match addr.family {
        Family::Effect => fx,
        Family::Midi => midi,
        Family::Instrument => return Some(addr),
    };
    if run.count == 0 {
        return Some(addr);
    }
    if run.contains(addr.index) && addr.chain.is_none() {
        let index = (addr.index - run.first) as i32;
        return Some(Address {
            chain: Some(0),
            slot: if addr.family == Family::Midi {
                MIDI_BASE - index
            } else {
                index
            },
            ..grouped
        });
    }
    if addr.index >= run.end() {
        addr.index -= if instrument { run.count } else { run.count - 1 };
    }
    Some(addr)
}

fn group(
    engine: &mut Engine,
    track: i32,
    midi_first: i32,
    midi_count: i32,
    with_instrument: bool,
    fx_first: i32,
    fx_count: i32,
) -> i32 {
    let Some(owner) = owner(engine, track) else {
        return -2;
    };
    let manifest = engine.document().manifest();
    let node = bus(manifest, owner);
    let fx = list(node, "devices");
    let midi = list(node, "midiEffects");
    let Some(fx_run) = Run::checked(fx_first, fx_count, fx.len()) else {
        return -2;
    };
    let Some(midi_run) = Run::checked(midi_first, midi_count, midi.len()) else {
        return -2;
    };
    let has_fx = fx_run.count != 0;
    let has_midi = midi_run.count != 0;
    if !has_fx && !has_midi && !with_instrument {
        return -2;
    }
    if (has_midi || with_instrument) && !instrument_track(manifest, owner) {
        return -7;
    }
    let instrument = with_instrument
        .then(|| Family::Instrument.pick(node, 0))
        .flatten();
    if with_instrument && instrument.is_none() {
        return -2;
    }
    if (with_instrument
        && ((has_midi && midi_run.end() != midi.len()) || (has_fx && fx_run.first != 0)))
        || (!with_instrument && has_fx && has_midi)
    {
        return -3;
    }
    let fx = &fx[fx_run.first..fx_run.end()];
    let midi = &midi[midi_run.first..midi_run.end()];
    if fx.iter().any(|child| !child.is_object()) || midi.iter().any(|child| !child.is_object()) {
        return -2;
    }
    if fx
        .iter()
        .any(|child| read_i32(child, "builtinKind", 0) == 5)
        || midi.iter().any(|child| read_i32(child, "kind", 0) == 6)
    {
        return -4;
    }
    if midi
        .iter()
        .any(|child| !(0..=5).contains(&read_i32(child, "kind", 0)))
    {
        return -5;
    }
    if instrument.is_some_and(|inst| {
        matches!(read_i32(inst, "kind", 0), 3 | 19 | 20)
            || read_i32(inst, "kind", 0) == 10
                && inst["sampler"]["sample"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            || inst["wavetables"]
                .as_array()
                .is_some_and(|tables| !tables.is_empty())
    }) {
        return -6;
    }

    let (kind, family, at) = if with_instrument {
        (RackKind::Instrument, Family::Instrument, 0)
    } else if has_midi {
        (RackKind::Midi, Family::Midi, midi_run.first)
    } else {
        (RackKind::Audio, Family::Effect, fx_run.first)
    };
    let grouped = Address::flat(family, at);
    let host = family.host(at);
    let fx = fx.to_vec();
    let midi = midi.to_vec();
    let instrument = instrument.cloned();
    let mut identities = (*engine.routing_identities).clone();
    identities.group(
        track,
        host,
        fx_run.first..fx_run.end(),
        midi_run.first..midi_run.end(),
    );
    let node = match owner {
        LinkOwner::Track(index) => ndms_engine::NodeId::Track(index),
        LinkOwner::Master => ndms_engine::NodeId::Master,
    };
    let id = ndms_engine::EffectId {
        node,
        slot: (!with_instrument && !has_midi).then_some(fx_run.first),
    };
    let continuation = if with_instrument {
        ndms_engine::InsertContinuation::GroupInstrument {
            effects: fx_run.count,
            midi_first: midi_run.first,
            midi_count: midi_run.count,
        }
    } else if has_midi {
        ndms_engine::InsertContinuation::GroupMidi {
            first: midi_run.first,
            count: midi_run.count,
        }
    } else {
        ndms_engine::InsertContinuation::GroupAudio {
            count: fx_run.count,
        }
    };
    let result = engine.edit_retaining_insert(id, continuation, |engine| engine.edit_document(true, |document| {
        let mut manifest = document.manifest().clone();
        let mut chain = Chain {
            effects: fx.iter().map(|row| child(document,row,Family::Effect)).collect::<Result<_,_>>()?,
            midi: midi.iter().map(|row| child(document,row,Family::Midi)).collect::<Result<_,_>>()?,
            ..Chain::default()
        };
        if let Some(row) = &instrument {
            chain.instrument = child(document,row,Family::Instrument)?;
            if chain.instrument.kind == 1 { chain.sampler = Some(sampler(document,&row["sampler"])?); }
        }
        if !with_instrument {
            chain.name = if has_fx {
                crate::devices::AUDIO_NAMES.get(read_i32(&fx[0],"builtinKind",0) as usize).copied().unwrap_or("").to_owned()
            } else {
                ["Nota Arpeggiator","Nota Chord","Nota Scale","Nota Length","Nota Velocity","Nota Random"]
                    [read_i32(&midi[0],"kind",0) as usize].to_string()
            };
        }
        let mut rack = RackState::empty(kind);
        rack.chains.push(chain);
        let (document, reference) = document.with_plugin_state(&rack.encode().map_err(|_| INVALID)?).map_err(|_| INVALID)?;
        let map = |address| remap_group(address,grouped,with_instrument,midi_run,fx_run);
        paths::remap(&mut manifest, owner, map)?;
        let node = bus_mut(&mut manifest, owner)?;
        let route_for = |row: &Value, slot: i32| {
            let source = read_i32(row,"sidechainSource",-1);
            (source >= 0).then(|| json!({
                "host":host,"chain":0,"slot":slot,"source":source,
                "part":read_i32(row,"sidechainPart",-1),
                "tapPre":row["sidechainTapPre"].as_bool().unwrap_or(false),
                "gainDb":read_f32(row,"sidechainGain",0.0),
                "mix":read_f32(row,"sidechainMix",1.0)
            }))
        };
        let keys: Vec<_> = fx.iter().enumerate().filter_map(|(slot,row)| route_for(row,slot as i32))
            .chain(instrument.as_ref().and_then(|row| route_for(row,-1))).collect();
        if !keys.is_empty() { list_mut(node,"nestedSidechains")?.extend(keys); }
        let mut routes = Vec::new();
        for (index,row) in list(node,"midiEffects")[midi_run.first..midi_run.end()].iter().enumerate() {
            if let Some(address) = paths::cc_address(row,false) {
                let mut route = json!({"host":host,"chain":0,"index":index,"param":read_i32(row,"ccDestParam",-1),"depth":read_f32(row,"ccDepth",1.0)});
                if read_i32(&route,"param",-1) >= 0 {
                    paths::set_cc_address(&mut route,true,Some(address));
                    routes.push(route);
                }
            }
        }
        if !routes.is_empty() { list_mut(node,"nestedCcRoutes")?.extend(routes); }
        if with_instrument {
            if has_fx { list_mut(node,"devices")?.drain(..fx_run.end()); }
            if has_midi { list_mut(node,"midiEffects")?.drain(midi_run.first..midi_run.end()); }
            node["instrument"] = json!({"kind":3,"state":reference});
        } else {
            let (field,run,row) = if has_midi { ("midiEffects",midi_run,json!({"kind":6,"state":reference})) }
                else { ("devices",fx_run,json!({"builtinKind":5,"state":reference})) };
            list_mut(node,field)?.splice(run.first..run.end(),[row]);
        }
        Ok((document.with_manifest(manifest).map_err(|_|INVALID)?,host))
    }));
    if result.is_ok() {
        identities.install(engine);
    }
    result.unwrap_or(-5)
}

fn flat_row(
    document: &mut ProjectDocument,
    child: &Child,
    family: Family,
) -> Result<Value, NotaResult> {
    let mut row = json!({"bypassed":child.bypassed});
    row[if family == Family::Effect {
        "builtinKind"
    } else {
        "kind"
    }] = json!(child.kind);
    if !child.params.is_empty() {
        row["params"] = json!(child.params);
    }
    if !child.plugin_id.is_empty() {
        row["pluginId"] = json!(child.plugin_id);
    }
    let bytes = match &child.payload {
        Payload::Bytes(bytes) => std::borrow::Cow::Borrowed(bytes.as_slice()),
        Payload::Rack(rack) => std::borrow::Cow::Owned(rack.encode().map_err(|_| INVALID)?),
    };
    for (field, bytes) in [
        ("state", bytes.as_ref()),
        ("preview", child.preview.as_slice()),
    ] {
        if !bytes.is_empty() {
            let (staged, reference) = document.with_plugin_state(bytes).map_err(|_| INVALID)?;
            *document = staged;
            row[field] = json!(reference);
        }
    }
    Ok(row)
}

fn restore_sampler(
    document: &mut ProjectDocument,
    sample: &EmbeddedSample,
) -> Result<Value, NotaResult> {
    let mut row = json!({"rootNote":sample.root,"loop":sample.loop_enabled});
    if sample.frames == 0 {
        return Ok(row);
    }
    let channels = u16::try_from(sample.channels).map_err(|_| INVALID)?;
    let rate = sample.sample_rate.round() as u32;
    if !(1..=2).contains(&channels) || rate == 0 || f64::from(rate) != sample.sample_rate {
        return Err(INVALID);
    }
    let audio = Audio {
        sample_rate: rate,
        frames: sample
            .samples
            .chunks_exact(usize::from(channels))
            .map(|frame| [frame[0], *frame.last().unwrap()])
            .collect(),
    };
    let temp = tempfile::tempdir().map_err(|_| INVALID)?;
    let wav_path = temp.path().join("rack-sample.wav");
    audio
        .write_wav_with_channels(&wav_path, channels)
        .map_err(|_| INVALID)?;
    let wav = std::fs::read(&wav_path).map_err(|_| INVALID)?;
    let (staged, reference) = document.with_plugin_state(&wav).map_err(|_| INVALID)?;
    let path = staged
        .resolve_bundle_file(&reference)
        .map_err(|_| INVALID)?;
    let parent = path.parent().ok_or(INVALID)?;
    *document = staged
        .with_sample_file(parent, &path)
        .map_err(|_| INVALID)?;
    row["sample"] = json!(path.to_str().ok_or(INVALID)?);
    Ok(row)
}

fn remap_ungroup(
    address: Address,
    grouped: Address,
    midi_start: usize,
    fx: usize,
    midi: usize,
) -> Option<Address> {
    let mut addr = address;
    if grouped.family == Family::Instrument
        && addr.family == Family::Instrument
        && addr.index == 1
        && addr.chain.is_some()
    {
        return Some(Address { index: 0, ..addr });
    }
    if addr.family == grouped.family && addr.index == grouped.index {
        if addr.chain != Some(0) {
            return None;
        }
        return match addr.slot {
            -1 if grouped.family == Family::Instrument => {
                Some(Address::flat(Family::Instrument, 0))
            }
            slot if slot >= 0 && grouped.family != Family::Midi && (slot as usize) < fx => {
                Some(Address::flat(
                    Family::Effect,
                    if grouped.family == Family::Instrument {
                        slot as usize
                    } else {
                        grouped.index + slot as usize
                    },
                ))
            }
            slot if slot <= MIDI_BASE && grouped.family != Family::Effect => {
                let index = (i64::from(MIDI_BASE) - i64::from(slot)) as usize;
                (index < midi).then(|| Address::flat(Family::Midi, midi_start + index))
            }
            _ => None,
        };
    }
    if grouped.family == Family::Instrument && addr.family == Family::Effect {
        addr.index += fx;
    } else if addr.family == grouped.family && addr.index > grouped.index {
        addr.index = addr.index - 1
            + if addr.family == Family::Effect {
                fx
            } else {
                midi
            };
    }
    Some(addr)
}

fn ungroup(engine: &mut Engine, track: i32, family: Family, index: i32) -> Result<(i32, i32), i32> {
    let owner = owner(engine, track).ok_or(-2)?;
    let at = if family == Family::Instrument {
        0
    } else {
        usize::try_from(index).map_err(|_| -2)?
    };
    let grouped = Address::flat(family, at);
    let host = family.host(at);
    let rack = read_rack(engine, track, host).map_err(|_| -2)?;
    if rack.kind == RackKind::Drum {
        return Err(-4);
    }
    let [chain] = rack.chains.as_slice() else {
        return Err(-3);
    };
    if family == Family::Instrument
        && chain.instrument.kind < 0
        && chain.instrument.plugin_id.is_empty()
    {
        return Err(-5);
    }
    let mix_default = (chain.gain - 1.0).abs() < 1e-6
        && chain.pan.abs() < 1e-6
        && !chain.mute
        && !chain.solo
        && chain.key == [0, 127]
        && chain.velocity == [0, 127]
        && chain.transpose == 0
        && (chain.velocity_scale - 1.0).abs() < 1e-6
        && chain.select == [0, 127];
    let dropped = i32::from(!rack.mappings.is_empty()) | (i32::from(!mix_default) << 1);
    let mut identities = (*engine.routing_identities).clone();
    identities.ungroup(track, host, at);
    let result = engine
        .edit_document(true, |original| {
            let mut document = original.clone();
            let mut manifest = document.manifest().clone();
            let node = bus_mut(&mut manifest, owner)?;
            let mut effect_rows = chain
                .effects
                .iter()
                .map(|child| flat_row(&mut document, child, Family::Effect))
                .collect::<Result<Vec<_>, _>>()?;
            let mut midi_rows = chain
                .midi
                .iter()
                .map(|child| flat_row(&mut document, child, Family::Midi))
                .collect::<Result<Vec<_>, _>>()?;
            let mut instrument = if family == Family::Instrument {
                flat_row(&mut document, &chain.instrument, Family::Instrument)?
            } else {
                Value::Null
            };
            if let Some(sample) = &chain.sampler {
                instrument["sampler"] = restore_sampler(&mut document, sample)?;
            }
            let midi_start = if family == Family::Instrument {
                list(node, "midiEffects").len()
            } else {
                at
            };
            let map = |address| {
                remap_ungroup(
                    address,
                    grouped,
                    midi_start,
                    effect_rows.len(),
                    midi_rows.len(),
                )
            };
            let keys: Vec<_> = list(node, "nestedSidechains")
                .iter()
                .filter(|row| read_i32(row, "host", 0) == host)
                .cloned()
                .collect();
            let routes: Vec<_> = list(node, "nestedCcRoutes")
                .iter()
                .filter(|row| read_i32(row, "host", 0) == host)
                .cloned()
                .collect();
            for field in ["nestedSidechains", "nestedCcRoutes"] {
                paths::retain(node, field, |row| read_i32(row, "host", 0) != host)?;
            }
            let placements = routes
                .into_iter()
                .filter_map(|row| {
                    let index = usize::try_from(read_i32(&row, "index", 0)).ok()?;
                    let address = paths::cc_address(&row, true).and_then(map);
                    Some((index, row, address))
                })
                .collect::<Vec<_>>();
            paths::remap(&mut manifest, owner, map)?;
            for (index, row, target) in placements {
                if let Some(child) = midi_rows.get_mut(index) {
                    child["ccDestParam"] = json!(read_i32(&row, "param", -1));
                    child["ccDepth"] = json!(read_f32(&row, "depth", 1.0));
                    paths::set_cc_address(child, false, target);
                }
            }
            for key in keys {
                let slot = read_i32(&key, "slot", 0);
                let row = if slot == -1 {
                    Some(&mut instrument)
                } else {
                    usize::try_from(slot)
                        .ok()
                        .and_then(|slot| effect_rows.get_mut(slot))
                };
                if let Some(row) = row {
                    for (dst, src) in [
                        ("sidechainSource", "source"),
                        ("sidechainPart", "part"),
                        ("sidechainTapPre", "tapPre"),
                        ("sidechainGain", "gainDb"),
                        ("sidechainMix", "mix"),
                    ] {
                        if let Some(value) = key.get(src) {
                            row[dst] = value.clone();
                        }
                    }
                }
            }
            let node = bus_mut(&mut manifest, owner)?;
            let restored =
                effect_rows.len() + midi_rows.len() + usize::from(family == Family::Instrument);
            match family {
                Family::Effect => {
                    list_mut(node, "devices")?.splice(at..=at, effect_rows);
                }
                Family::Midi => {
                    list_mut(node, "midiEffects")?.splice(at..=at, midi_rows);
                }
                Family::Instrument => {
                    list_mut(node, "midiEffects")?.extend(midi_rows);
                    list_mut(node, "devices")?.splice(..0, effect_rows);
                    node["instrument"] = instrument;
                }
            }
            Ok((
                document.with_manifest(manifest).map_err(|_| INVALID)?,
                (restored as i32, dropped),
            ))
        })
        .map_err(|_| -5);
    if result.is_ok() {
        identities.install(engine);
    }
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_group_devices(
    handle: *mut NotaEngine,
    track: i32,
    midi_first: i32,
    midi_count: i32,
    with_instrument: i32,
    fx_first: i32,
    fx_count: i32,
) -> i32 {
    access(handle, -2, -2, |engine| {
        group(
            engine,
            track,
            midi_first,
            midi_count,
            with_instrument != 0,
            fx_first,
            fx_count,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_wrap_device_in_rack(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        group(engine, track, -1, 0, false, index, 1).max(-1)
    })
}

/// # Safety
/// A non-null flags output points to writable, aligned storage for one integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_ungroup_rack(
    handle: *mut NotaEngine,
    track: i32,
    family: i32,
    index: i32,
    dropped: *mut i32,
) -> i32 {
    if !optional_out(dropped) {
        return -2;
    }
    unsafe { write_out(dropped, 0) };
    access(handle, -2, -2, |engine| {
        let Some(family) = Family::from_code(family) else {
            return -2;
        };
        match ungroup(engine, track, family, index) {
            Ok((count, flags)) => {
                unsafe { write_out(dropped, flags) };
                count
            }
            Err(code) => code,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_unwrap_rack(handle: *mut NotaEngine, track: i32, index: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        ungroup(engine, track, Family::Effect, index).map_or(-1, |(count, _)| count)
    })
}

#[cfg(test)]
#[test]
fn offline_wrap_moves_a_live_builtin_tail_into_the_rack() {
    let engine = crate::nota_engine_create();
    let track = crate::access(engine, -1, -1, |engine| {
        engine
            .add_track_row(json!({
                "type": 1,
                "instrument": {"kind": 0},
                "devices": [{"builtinKind": 2}],
                "midiClips": [{"startBeat":0.0,"lengthBeats":4.0,
                    "notes":[{"pitch":60,"start":0.0,"length":0.25,"velocity":1.0}]}]
            }))
            .unwrap()
    });
    let rate = 44_100.0;
    for parameter in [12, 19] {
        assert_eq!(
            crate::devices::nota_device_set_param(engine, track, 0, parameter, 1.0),
            NotaResult::Ok
        );
    }
    assert_eq!(crate::nota_transport_play(engine), NotaResult::Ok);
    let render = || {
        let mut output = [0.0_f32; 1024];
        assert_eq!(
            unsafe { crate::nota_engine_render_offline_at(engine, output.as_mut_ptr(), 512, rate) },
            NotaResult::Ok
        );
        let energy: f32 = output.iter().map(|sample| sample * sample).sum();
        (energy / output.len() as f32).sqrt()
    };
    (0..30).for_each(|_| {
        render();
    });
    assert_eq!(
        crate::devices::nota_device_set_param(engine, track, 0, 11, 1.0),
        NotaResult::Ok
    );
    for _ in 0..29 {
        render();
    }
    let before = render();
    assert_eq!(nota_track_wrap_device_in_rack(engine, track, 0), 0);
    let after = render();
    assert!(
        before > 1e-4 && after > before * 0.5,
        "tail: {before} → {after}"
    );
    crate::nota_engine_destroy(engine);
}

#[cfg(test)]
#[test]
fn offline_group_preserves_voices_and_delivers_original_note_off() {
    fn session() -> (*mut NotaEngine, i32) {
        let handle = crate::nota_engine_create();
        let track = access(handle, -1, -1, |engine| {
            engine
                .add_track_row(json!({
                    "type": 1,
                    "instrument": {"kind": 0},
                    "midiEffects": [{"kind": 1}, {"kind": 2}],
                    "midiClips": [{"startBeat": 0.0, "lengthBeats": 4.0,
                        "notes": [{"pitch": 60, "start": 0.0, "length": 0.25, "velocity": 1.0}]}]
                }))
                .unwrap()
        });
        assert_ne!(
            access(handle, -1, -1, |engine| {
                engine
                    .add_track_row(json!({
                        "type": 1,
                        "instrument": {"kind": 0},
                        "midiClips": [{"startBeat": 0.0, "lengthBeats": 4.0,
                            "notes": [{"pitch": 46, "start": 0.0, "length": 0.5, "velocity": 0.6}]}]
                    }))
                    .unwrap()
            }),
            track
        );
        assert_eq!(crate::nota_transport_play(handle), NotaResult::Ok);
        (handle, track)
    }

    fn block(handle: *mut NotaEngine) -> [f32; 1024] {
        let mut output = [0.0; 1024];
        assert_eq!(
            unsafe {
                crate::nota_engine_render_offline_at(handle, output.as_mut_ptr(), 512, 44_100.0)
            },
            NotaResult::Ok
        );
        output
    }

    for (instrument, first, count) in [(0, 0, 2), (0, 1, 1), (1, 0, 2), (1, 1, 1)] {
        let (edited, track) = session();
        let (reference, _) = session();
        assert_eq!(block(edited), block(reference));
        let host = nota_track_group_devices(edited, track, first, count, instrument, -1, 0);
        assert_eq!(host, if instrument == 1 { -1 } else { -1000 - first });
        let mut peak = 0.0_f32;
        let mut release = 0.0_f32;
        for _ in 0..100 {
            let a = block(edited);
            let b = block(reference);
            assert!(
                a.iter()
                    .zip(b)
                    .all(|(actual, expected)| (actual - expected).abs() <= 1e-6),
                "instrument {instrument}, run {first}+{count}, peak {peak}"
            );
            release = a.into_iter().map(f32::abs).fold(0.0, f32::max);
            peak = peak.max(release);
        }
        assert!(peak > 0.01 && release < 1e-6, "peak {peak}, end {release}");
        crate::nota_engine_destroy(edited);
        crate::nota_engine_destroy(reference);
    }
}
