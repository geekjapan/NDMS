// SPDX-License-Identifier: AGPL-3.0-only
// Reads what WavetableSynth::setState reads, Nota ea4778c2 WavetableParams.cpp 353-428.

use super::authoring::encode;
use super::params::PARAMETERS;
use super::table::{MAX_FRAMES, SIZE, StoredSlot, StoredTable, TAG, decode_state};
use crate::recovery::{Reader, checked, intact, recover_parameters};

struct OwnedTable {
    name: String,
    origin: u8,
    truncated: [bool; 2],
    samples: Vec<u8>,
}

#[derive(Default)]
struct OwnedSlot {
    active: bool,
    missing: String,
    table: Option<OwnedTable>,
}

pub(crate) fn recover_state(bytes: &[u8]) -> Option<Vec<u8>> {
    if let Ok((params, slots)) = decode_state(bytes)
        && intact(params, &PARAMETERS)
        && slots
            .iter()
            .filter_map(|slot| slot.table)
            .all(|table| table.samples().all(playable))
    {
        return None;
    }
    let section = section(bytes);
    let params = &bytes[..bytes.len() - section.map_or(0, |section| section.len() + 8)];
    let params = recover_parameters(params, &PARAMETERS);
    let tables = section
        .and_then(slots)
        .map(|slots| encode(&params, slots.each_ref().map(borrowed), false));
    let candidates = tables.into_iter().chain([params]);
    Some(checked(candidates, |bytes| decode_state(bytes).is_ok()))
}

fn playable(sample: f32) -> bool {
    sample.is_finite() && sample.abs() <= f32::MAX / 65_536.0
}

/// The table section between the two tags, found from the end of the state.
fn section(bytes: &[u8]) -> Option<&[u8]> {
    let (rest, footer) = bytes.split_last_chunk::<8>()?;
    let size = u32::from_le_bytes(footer[..4].try_into().unwrap()) as usize;
    let start = rest.len().checked_sub(size)?;
    let section = &rest[start..];
    (&footer[4..] == TAG && section.starts_with(TAG)).then_some(section)
}

/// A section that ends early or comes from a newer version leaves the built-in tables.
fn slots(section: &[u8]) -> Option<[OwnedSlot; 2]> {
    let mut reader = Reader(&section[TAG.len()..]);
    if reader.u32()? != 1 {
        return None;
    }
    let mut slots = [OwnedSlot::default(), OwnedSlot::default()];
    for slot in &mut slots {
        slot.active = reader.byte()? != 0;
    }
    for index in 0..slots.len() {
        let present = reader.byte()? != 0;
        slots[index].missing = name(&mut reader)?;
        if !present {
            continue;
        }
        slots[index].table = if index == 1 && reader.byte()? != 0 {
            slots[0].table.as_ref().map(|table| OwnedTable {
                name: table.name.clone(),
                samples: table.samples.clone(),
                ..*table
            })
        } else {
            let name = name(&mut reader)?;
            let origin = reader.byte()?;
            let truncated = [reader.byte()? != 0, reader.byte()? != 0];
            let frames = reader.u32()? as usize;
            if !(1..=MAX_FRAMES).contains(&frames) {
                return None;
            }
            let samples = reader.take(frames * SIZE * 4)?;
            Some(OwnedTable {
                name,
                origin,
                truncated,
                samples: StoredTable::floats(samples)
                    .flat_map(|sample| if playable(sample) { sample } else { 0.0 }.to_le_bytes())
                    .collect(),
            })
        };
    }
    Some(slots)
}

fn name(reader: &mut Reader<'_>) -> Option<String> {
    let size = u16::from_le_bytes(reader.take(2)?.try_into().unwrap());
    reader
        .take(usize::from(size))
        .map(|name| String::from_utf8_lossy(name).into_owned())
}

fn borrowed(slot: &OwnedSlot) -> StoredSlot<'_> {
    StoredSlot {
        active: slot.active,
        missing: &slot.missing,
        table: slot.table.as_ref().map(|table| StoredTable {
            name: &table.name,
            origin: table.origin,
            truncated_length: table.truncated[0],
            truncated_frames: table.truncated[1],
            bytes: &table.samples,
        }),
    }
}
