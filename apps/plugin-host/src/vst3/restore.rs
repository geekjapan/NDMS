// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::PluginError;
use plughost_core::{PluginInfo, PluginState};

pub(super) fn decode(info: &PluginInfo, bytes: &[u8]) -> Result<PluginState, PluginError> {
    if bytes.len() > ndms_plugins::PluginState::MAX_BYTES {
        return Err(PluginError::InvalidState);
    }
    if let Some(payload) = bytes.strip_prefix(b"VC2!") {
        return juce_state(info, payload).ok_or(PluginError::InvalidState);
    }
    PluginState::from_bytes(bytes).map_err(|_| PluginError::InvalidState)
}

// JUCE 8 writes a little-endian byte count, single-line XML, and one trailing NUL.
fn juce_state(info: &PluginInfo, payload: &[u8]) -> Option<PluginState> {
    let (size, xml) = payload.split_first_chunk::<4>()?;
    let xml = xml.strip_suffix(&[0])?;
    if u32::from_le_bytes(*size) as usize != xml.len() {
        return None;
    }
    let xml = std::str::from_utf8(xml).ok()?.trim();
    let xml = xml
        .strip_prefix(r#"<?xml version="1.0" encoding="UTF-8"?>"#)
        .unwrap_or(xml);
    let body = xml
        .trim()
        .strip_prefix("<VST3PluginState>")?
        .strip_suffix("</VST3PluginState>")?
        .trim();
    let (component, rest) = body
        .strip_prefix("<IComponent>")?
        .split_once("</IComponent>")?;
    let controller = match rest.trim() {
        "" => None,
        text => Some(memory_block(
            text.strip_prefix("<IEditController>")?
                .strip_suffix("</IEditController>")?,
        )?),
    };
    Some(PluginState::new(info, memory_block(component)?, controller))
}

// MemoryBlock::toBase64Encoding uses little-endian 6-bit groups and a decimal byte count.
fn memory_block(value: &str) -> Option<Vec<u8>> {
    let (count, encoded) = value.split_once('.')?;
    let len = count.parse::<usize>().ok()?;
    if len != encoded.len() * 6 / 8
        || (len * 8).div_ceil(6) != encoded.len()
        || !count.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(len);
    let mut bits = 0u16;
    let mut available = 0;
    for byte in encoded.bytes() {
        let digit = match byte {
            b'.' => 0,
            b'A'..=b'Z' => byte - b'A' + 1,
            b'a'..=b'z' => byte - b'a' + 27,
            b'0'..=b'9' => byte - b'0' + 53,
            b'+' => 63,
            _ => return None,
        };
        bits |= (digit as u16) << available;
        available += 6;
        if available >= 8 {
            bytes.push(bits as u8);
            bits >>= 8;
            available -= 8;
        }
    }
    (bits == 0).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plughost_core::{PluginFormat, PluginId, PluginKind};

    fn fixture() -> PluginInfo {
        PluginInfo::new(
            PluginId::new(PluginFormat::Vst3, "0123456789ABCDEFFEDCBA9876543210"),
            "Fixture",
            PluginKind::Effect,
        )
    }

    fn juce(xml: &str) -> Vec<u8> {
        let mut bytes = b"VC2!".to_vec();
        bytes.extend((xml.len() as u32).to_le_bytes());
        bytes.extend(xml.as_bytes());
        bytes.push(0);
        bytes
    }

    #[test]
    fn nota_vst3_component_and_controller_restore_without_changing_native_states() {
        let info = fixture();
        let bytes = juce(
            r#"<?xml version="1.0" encoding="UTF-8"?> <VST3PluginState><IComponent>4..Dv+.B</IComponent><IEditController>2.UoJ</IEditController></VST3PluginState>"#,
        );
        let state = decode(&info, &bytes).unwrap();
        assert_eq!(state.id(), &info.id);
        assert_eq!(state.component(), [0, 1, 255, 128]);
        assert_eq!(state.controller(), Some([85, 170].as_slice()));
        let native = state.to_bytes();
        assert_eq!(decode(&info, &native).unwrap(), state);
        let simple = juce("<VST3PluginState><IComponent>1.+C</IComponent></VST3PluginState>");
        let mono = decode(&info, &simple).unwrap();
        assert_eq!(mono.component(), [255]);
        assert!(mono.controller().is_none());
        let large = juce(&format!(
            "<VST3PluginState><IComponent>24576.{}</IComponent></VST3PluginState>",
            ".".repeat(32768)
        ));
        assert_eq!(decode(&info, &large).unwrap().component(), [0; 24576]);
    }

    #[test]
    fn the_form_for_nota_restores_the_saved_component_and_controller() {
        let info = fixture();
        let id = ndms_plugins::PluginId::Vst3([1; 16]);
        for length in 0..9 {
            let bytes: Vec<u8> = (0..length)
                .map(|byte: u8| byte.wrapping_mul(37) ^ 5)
                .collect();
            for controller in [None, Some(vec![]), Some(bytes.clone())] {
                let state = PluginState::new(&info, bytes.clone(), controller);
                let native = state.to_bytes();
                let nota = ndms_plugins::nota_state(id, &native).unwrap();
                assert!(nota.starts_with(b"VC2!"));
                assert_eq!(decode(&info, &nota).unwrap(), state);
                for end in 4..native.len() {
                    assert_eq!(ndms_plugins::nota_state(id, &native[..end]), None);
                }
            }
        }
    }

    #[test]
    fn malformed_or_oversized_juce_states_stay_rejected() {
        let info = fixture();
        let bad = |bytes: &[u8]| {
            assert!(matches!(
                decode(&info, bytes),
                Err(PluginError::InvalidState)
            ));
        };
        for inner in [
            "",
            "<IComponent>2.+C</IComponent>",
            "<IComponent>1.+D</IComponent>",
            "<IComponent>1.@@</IComponent>",
            "<IComponent>99999999999999999.AB</IComponent>",
            "<IComponent>1.+C</IComponent><IComponent>1.+C</IComponent>",
            "<IComponent>1.+C</IComponent><IEditController>2.Uo</IEditController>",
            "<IEditController>2.UoJ</IEditController>",
        ] {
            bad(&juce(&format!(
                "<VST3PluginState>{inner}</VST3PluginState>"
            )));
        }
        let mut bytes = juce("<VST3PluginState><IComponent>1.+C</IComponent></VST3PluginState>");
        for len in 0..bytes.len() {
            bad(&bytes[..len]);
        }
        bytes[4] += 1;
        bad(&bytes);
        bad(b"PHST");
    }
}
