// SPDX-License-Identifier: AGPL-3.0-only
//! What a damaged recording still holds. Only Chamber and Strata keep sound in their saved state.
//! Nota's `setState` keeps the readable part, and the strict readers of this crate refuse it.

const CHAMBER: u32 = 20;
const STRATA: u32 = 15;
const LAYERS: i32 = 8;
const FRAME: usize = 8;
const LAYER: usize = 12;
const HEADER: usize = 20;
/// Strata's longest loop (Strata.cpp 371-391 bounds it at the playback rate).
const LOOP_SECONDS: usize = 16;
const MAX_STATE: usize = 128 * 1024 * 1024;

/// The readable part of a damaged state, or `None` when `bytes` is intact or this effect keeps
/// no recording. An empty result means that no recorded sound is left.
pub fn recover_state(kind: u32, bytes: &[u8]) -> Option<Vec<u8>> {
    match kind {
        _ if bytes.is_empty() => None,
        CHAMBER => chamber(bytes),
        STRATA => strata(bytes),
        _ => None,
    }
}

fn words<const N: usize>(bytes: &mut &[u8]) -> Option<[u32; N]> {
    let mut words = [0; N];
    for word in &mut words {
        *word = u32::from_le_bytes(bytes.split_off(..4)?.try_into().unwrap());
    }
    Some(words)
}

fn sample(bytes: &[u8]) -> f32 {
    f32::from_le_bytes(bytes.try_into().unwrap())
}

/// Copy PCM. A value that no device can play becomes silence.
fn put_samples(output: &mut Vec<u8>, pcm: &[u8]) {
    output.extend(pcm.chunks_exact(4).flat_map(|bytes| {
        let value = sample(bytes);
        if value.is_finite() { value } else { 0.0 }.to_le_bytes()
    }));
}

fn finite(pcm: &[u8]) -> bool {
    pcm.chunks_exact(4).all(|bytes| sample(bytes).is_finite())
}

struct Response<'a> {
    version: u32,
    present: u32,
    name: &'a [u8],
    layout: [u32; 3],
    pcm: &'a [u8],
}

fn response<'a>(input: &mut &'a [u8]) -> Option<Response<'a>> {
    if input.split_off(..4)? != b"CHMB" {
        return None;
    }
    let [version, present] = words(input)?;
    let mut response = Response {
        version,
        present,
        name: &[],
        layout: [0; 3],
        pcm: &[],
    };
    if present != 0 {
        let [size] = words(input)?;
        response.name = input.split_off(..size as usize)?;
        response.layout = words(input)?;
        let [rate, channels, frames] = response.layout;
        let rate = f32::from_bits(rate);
        if !rate.is_finite() || rate <= 0.0 || !(1..=4).contains(&channels) || frames == 0 {
            return None;
        }
        let size = (frames as usize).checked_mul(channels as usize * 4)?;
        response.pcm = input.split_off(..size)?;
    }
    Some(response)
}

/// Chamber.cpp 642-685: a response with a missing part leaves the built-in one.
fn chamber(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut input = bytes;
    let Some(found) = response(&mut input) else {
        return Some(Vec::new());
    };
    if found.version == 1 && found.present <= 1 && input.is_empty() && finite(found.pcm) {
        return None;
    }
    if found.present == 0 {
        return Some(Vec::new());
    }
    let mut state = b"CHMB".to_vec();
    for word in [1, 1, found.name.len() as u32] {
        state.extend(word.to_le_bytes());
    }
    state.extend(found.name);
    state.extend(found.layout.into_iter().flat_map(u32::to_le_bytes));
    put_samples(&mut state, found.pcm);
    Some(state)
}

/// Strata.cpp 371-423: a layer without all of its sound ends in silence.
fn strata(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut input = bytes;
    let Some(header) = words::<5>(&mut input) else {
        return Some(Vec::new());
    };
    let [version, rate, frames, bars, count] = header.map(|word| word as i32);
    let layers = count.clamp(0, LAYERS) as usize;
    let layers = layers.min(input.len() / LAYER);
    let (table, pcm) = input.split_at(layers * LAYER);
    let whole = |frames: usize| layers * frames * FRAME;
    let layer_is_valid = |layer: &[u8]| {
        let [muted, status] = [&layer[4..8], &layer[8..]]
            .map(|bytes| i32::from_le_bytes(bytes.try_into().unwrap()));
        sample(&layer[..4]).is_finite()
            && (0..=1).contains(&muted)
            && (0..=2).contains(&status)
    };
    if version == 1
        && rate > 0
        && frames >= 0
        && bars >= 1
        && layers as i64 == i64::from(count)
        && pcm.len() as u64 == layers as u64 * frames as u64 * FRAME as u64
        && table.chunks_exact(LAYER).all(layer_is_valid)
        && finite(pcm)
    {
        return None;
    }
    let mut longest = LOOP_SECONDS
        * match rate {
            8_000..=384_000 => rate as usize,
            _ => 44_100,
        };
    if HEADER + whole(longest.min(frames.max(0) as usize)) > MAX_STATE {
        longest = LOOP_SECONDS * 44_100;
    }
    let frames = longest.min(frames.max(0) as usize);
    let rate = if rate > 0 { rate } else { 44_100 };
    let mut state = Vec::with_capacity(HEADER + layers * LAYER + whole(frames));
    for word in [1, rate, frames as i32, bars.max(1), layers as i32] {
        state.extend(word.to_le_bytes());
    }
    for layer in table.chunks_exact(LAYER) {
        let gain = sample(&layer[..4]);
        let muted = layer[4..8] != [0; 4];
        let gains = crate::STRATA_LAYER_GAIN_DB;
        let gain = if gain.is_finite() {
            gain.clamp(*gains.start(), *gains.end())
        } else {
            0.0
        };
        state.extend(gain.to_le_bytes());
        state.extend(i32::from(muted).to_le_bytes());
        // A layer saved while it recorded comes back finished.
        state.extend(if layer[8..] == 1_i32.to_le_bytes() {
            [1, 0, 0, 0]
        } else {
            [0; 4]
        });
    }
    let end = state.len() + whole(frames);
    put_samples(&mut state, &pcm[..pcm.len().min(whole(frames))]);
    state.resize(end, 0);
    Some(state)
}
