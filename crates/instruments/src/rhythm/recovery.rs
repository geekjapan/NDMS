// SPDX-License-Identifier: AGPL-3.0-only
// Reads what RhythmMachine::setState reads, Nota ea4778c2 RhythmMachine.cpp 499-625.

use ndms_effects::builtin_parameters;

use super::{
    BANK, BANK_SWITCH, BANKS, COUNT, MACRO, PADS, PARAMETERS, REGION, STATE_CHECK_RATE, STEPS,
    State,
};
use crate::recovery::{Reader, checked, readable};

const CELL: usize = 3;
const PATTERN: usize = BANKS * PADS * STEPS * CELL;
const MAX_EFFECTS: usize = 8;
const MAX_LINKS: u32 = 4096;
const LINK: usize = 7 * 4;

struct Effect {
    kind: u32,
    bypassed: bool,
    params: Vec<u8>,
    state: Vec<u8>,
}

#[derive(Default)]
struct Extras {
    chains: [Vec<Effect>; PADS],
    kit: Vec<u8>,
    links: Vec<u8>,
    names: [Vec<u8>; 8],
}

pub(crate) fn recover_state(bytes: &[u8]) -> Option<Vec<u8>> {
    if is_intact(bytes) {
        return None;
    }
    let mut reader = Reader(bytes);
    let count = match reader.take(4) {
        Some(b"RTH1") => REGION,
        Some(b"RTH2") => MACRO,
        Some(b"RTH3") => BANK,
        Some(b"RTH4") => COUNT,
        _ => return Some(Vec::new()),
    };
    let mut values = PARAMETERS.map(|parameter| parameter.default);
    for (value, parameter) in values[..count].iter_mut().zip(PARAMETERS) {
        let Some(stored) = reader.f32() else { break };
        *value = readable(stored, parameter);
    }
    if count < COUNT {
        values[BANK] = 0.0;
        values[BANK_SWITCH] = 0.0;
    }
    let selection = reader.take(4.min(reader.0.len())).unwrap_or_default();
    if let [bank, _, ..] = selection
        && count < COUNT
    {
        values[BANK] = f32::from((*bank).min(BANKS as u8 - 1)) / (BANKS - 1) as f32;
    }
    let mut fields = [0; 4];
    fields[..selection.len()].copy_from_slice(selection);
    // The cells after the last whole one keep the pattern of a new device.
    let mut pattern = new_pattern();
    let whole = reader.0.len().min(PATTERN) / CELL * CELL;
    pattern[..whole].copy_from_slice(reader.take(whole)?);
    let mut sources = [0; PADS];
    let mut extras = Extras::default();
    if whole == PATTERN {
        let stored = reader.take(PADS.min(reader.0.len()))?;
        for (source, stored) in sources.iter_mut().zip(stored) {
            *source = u8::from(*stored != 0);
        }
        extras = Extras::read(&mut reader);
    }
    let mut head = b"RTH4".to_vec();
    head.extend(values.iter().flat_map(|value| value.to_le_bytes()));
    head.extend(fields);
    head.extend(pattern);
    head.extend(sources);
    let with_effects = |states| [&head[..], &extras.bytes(states)].concat();
    Some(checked(
        [with_effects(true), with_effects(false), head.clone()],
        |bytes| State::read(Some(bytes), STATE_CHECK_RATE).is_ok(),
    ))
}

/// The strict structure, without building the pad effects.
fn is_intact(bytes: &[u8]) -> bool {
    State::parse(Some(bytes)).is_ok_and(|stored| {
        stored.pad_effects.iter().flatten().all(|effect| {
            effect.bypassed
                || builtin_parameters(effect.kind)
                    .is_some_and(|known| effect.values.len() / 4 <= known.len())
                    && ndms_effects::recover_state(effect.kind, effect.state).is_none()
        })
    })
}

fn new_pattern() -> Vec<u8> {
    let bytes = State::parse(None)
        .map(|stored| stored.state.initial_bytes())
        .unwrap_or_default();
    let first = 4 + COUNT * 4 + 4;
    bytes
        .get(first..first + PATTERN)
        .map_or_else(|| vec![0; PATTERN], <[u8]>::to_vec)
}

impl Extras {
    /// Each section may end early. What was read before the end stays.
    fn read(reader: &mut Reader<'_>) -> Self {
        let mut extras = Self::default();
        // The slot of each stored effect among those that are kept, for its state below.
        let mut kept = Vec::new();
        let mut tag = reader.u32().map(u32::to_le_bytes);
        if tag == Some(*b"RFX1") {
            'pads: for pad in 0..PADS {
                let Some(count) = reader.byte() else { break };
                for _ in 0..count {
                    let whole = extras.read_effect(reader, pad, &mut kept);
                    if whole.is_none() {
                        if reader.0.is_empty() {
                            break 'pads;
                        }
                        break;
                    }
                }
            }
            extras.kit = text(reader, 64).unwrap_or_default();
            tag = reader.u32().map(u32::to_le_bytes);
        }
        if tag == Some(*b"RMC1") {
            let count = reader.u32().unwrap_or_default().min(MAX_LINKS);
            for _ in 0..count {
                let Some(link) = reader.take(LINK) else { break };
                if extras.has_target(link) {
                    extras.links.extend(link);
                }
            }
            for name in &mut extras.names {
                let Some(stored) = text(reader, 32) else {
                    break;
                };
                *name = stored;
            }
            tag = reader.u32().map(u32::to_le_bytes);
        }
        // Effect state is an NDMS section after the last one that Nota reads.
        if tag == Some(*b"RDS1") {
            for slot in kept {
                let Some(state) = reader.u32().and_then(|size| reader.take(size as usize)) else {
                    break;
                };
                if let Some((pad, index)) = slot {
                    let effect: &mut Effect = &mut extras.chains[pad][index];
                    effect.state = ndms_effects::recover_state(effect.kind, state)
                        .unwrap_or_else(|| state.to_vec());
                }
            }
        }
        extras
    }

    fn read_effect(
        &mut self,
        reader: &mut Reader<'_>,
        pad: usize,
        kept: &mut Vec<Option<(usize, usize)>>,
    ) -> Option<()> {
        let kind = reader.u32()?;
        let bypassed = reader.byte()? != 0;
        let count = reader.u32()? as usize;
        let stored = count.min(reader.0.len() / 4);
        let params = reader.take(stored * 4)?;
        let chain = &mut self.chains[pad];
        let known = builtin_parameters(kind).filter(|_| chain.len() < MAX_EFFECTS);
        kept.push(known.is_some().then_some((pad, chain.len())));
        if let Some(known) = known {
            chain.push(Effect {
                kind,
                bypassed,
                params: params[..params.len().min(known.len() * 4)].to_vec(),
                state: Vec::new(),
            });
        }
        (stored == count).then_some(())
    }

    /// A link needs a control of the device or a pad effect that is still there.
    fn has_target(&self, link: &[u8]) -> bool {
        let word = |index: usize| -> [u8; 4] { link[index * 4..][..4].try_into().unwrap() };
        let int = |index| i32::from_le_bytes(word(index));
        let [knob, pad, device, parameter] = [0, 1, 2, 3].map(int);
        let effects = |pad: i32| {
            usize::try_from(pad)
                .ok()
                .and_then(|pad| self.chains.get(pad))
                .map_or(0, Vec::len) as i32
        };
        (0..8).contains(&knob)
            && [4, 5]
                .iter()
                .all(|&i| f32::from_le_bytes(word(i)).is_finite())
            && if device < 0 {
                (0..MACRO as i32).contains(&parameter)
            } else {
                device < effects(pad)
            }
    }

    fn bytes(&self, states: bool) -> Vec<u8> {
        let mut bytes = b"RFX1".to_vec();
        for chain in &self.chains {
            bytes.push(chain.len() as u8);
            for effect in chain {
                bytes.extend(effect.kind.to_le_bytes());
                bytes.push(u8::from(effect.bypassed));
                bytes.extend((effect.params.len() as u32 / 4).to_le_bytes());
                bytes.extend(&effect.params);
            }
        }
        put_text(&mut bytes, &self.kit);
        bytes.extend(b"RMC1");
        bytes.extend((self.links.len() as u32 / LINK as u32).to_le_bytes());
        bytes.extend(&self.links);
        for name in &self.names {
            put_text(&mut bytes, name);
        }
        if states
            && self
                .chains
                .iter()
                .flatten()
                .any(|effect| !effect.state.is_empty())
        {
            bytes.extend(b"RDS1");
            for effect in self.chains.iter().flatten() {
                put_text(&mut bytes, &effect.state);
            }
        }
        bytes
    }
}

fn text(reader: &mut Reader<'_>, limit: usize) -> Option<Vec<u8>> {
    let size = reader.u32().map(|size| size as usize)?;
    (size <= limit)
        .then(|| reader.take(size))
        .flatten()
        .map(<[u8]>::to_vec)
}

fn put_text(bytes: &mut Vec<u8>, text: &[u8]) {
    bytes.extend((text.len() as u32).to_le_bytes());
    bytes.extend(text);
}
