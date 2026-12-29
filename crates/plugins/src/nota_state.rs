// SPDX-License-Identifier: AGPL-3.0-only

//! The plug-in state that Nota's files keep. Nota stores what JUCE's `getStateInformation`
//! gives (JuceHostBackend.cpp:367-376). For VST3 this is XML with both parts of the state.

use std::borrow::Cow;

use crate::PluginId;

/// The state that Nota's files hold for a state that NDMS saved. `None` if Nota cannot read it.
pub fn nota_state(id: PluginId, state: &[u8]) -> Option<Cow<'_, [u8]>> {
    match id {
        PluginId::Vst3(_) if state.starts_with(NATIVE) => {
            let (component, controller) = vst3_parts(state)?;
            Some(Cow::Owned(juce_vst3(component, controller)?))
        }
        // A bank that is too large for Nota's form has only the NDMS form.
        PluginId::Vst2(_) if state.starts_with(b"NDP2") => None,
        _ => Some(Cow::Borrowed(state)),
    }
}

/// The container of `plughost_core::PluginState::to_bytes`, version 1.
const NATIVE: &[u8; 4] = b"PHST";

fn vst3_parts(state: &[u8]) -> Option<(&[u8], Option<&[u8]>)> {
    fn number(bytes: &mut &[u8]) -> Option<usize> {
        let (word, rest) = bytes.split_first_chunk::<8>()?;
        *bytes = rest;
        usize::try_from(u64::from_le_bytes(*word)).ok()
    }
    let mut rest = state.strip_prefix(NATIVE)?.strip_prefix(&[1, 0, 0, 0])?;
    if number(&mut rest)? != rest.len() {
        return None;
    }
    let [mut identity, mut component, mut controller] = [None; 3];
    while !rest.is_empty() {
        let (tag, after) = rest.split_first_chunk::<4>()?;
        rest = after;
        let length = number(&mut rest)?;
        let (section, after) = rest.split_at_checked(length)?;
        rest = after;
        let slot = match tag {
            b"IDEN" => &mut identity,
            b"COMP" => &mut component,
            b"CONT" => &mut controller,
            _ => return None,
        };
        if slot.replace(section).is_some() {
            return None;
        }
    }
    // The first byte of the identity tells the format.
    identity?.starts_with(&[1]).then_some(())?;
    Some((component?, controller))
}

/// JUCE's `VST3PluginInstance::getStateInformation` and `copyXmlToBinary`.
fn juce_vst3(component: &[u8], controller: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut xml =
        String::from(r#"<?xml version="1.0" encoding="UTF-8"?> <VST3PluginState><IComponent>"#);
    memory_block(&mut xml, component);
    xml.push_str("</IComponent>");
    if let Some(controller) = controller {
        xml.push_str("<IEditController>");
        memory_block(&mut xml, controller);
        xml.push_str("</IEditController>");
    }
    xml.push_str("</VST3PluginState>");
    let mut bytes = b"VC2!".to_vec();
    bytes.extend(u32::try_from(xml.len()).ok()?.to_le_bytes());
    bytes.extend(xml.as_bytes());
    bytes.push(0);
    Some(bytes)
}

/// `MemoryBlock::toBase64Encoding`: the byte count, then 6-bit groups from the low end.
fn memory_block(text: &mut String, bytes: &[u8]) {
    const DIGITS: &[u8; 64] = b".ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+";
    text.push_str(&bytes.len().to_string());
    text.push('.');
    for group in bytes.chunks(3) {
        let bits = group
            .iter()
            .rev()
            .fold(0u32, |bits, byte| bits << 8 | u32::from(*byte));
        for digit in 0..=group.len() {
            text.push(char::from(DIGITS[(bits >> (6 * digit)) as usize & 63]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: PluginId = PluginId::Vst3([7; 16]);

    #[test]
    fn only_states_that_nota_reads_have_a_nota_form() {
        // Fixed text from JUCE: component 00 01 ff 80 and controller 55 aa.
        let xml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?> <VST3PluginState>"#,
            "<IComponent>4..Dv+.B</IComponent><IEditController>2.UoJ</IEditController>",
            "</VST3PluginState>",
        );
        let mut nota = b"VC2!".to_vec();
        nota.extend((xml.len() as u32).to_le_bytes());
        nota.extend(xml.as_bytes());
        nota.push(0);
        assert_eq!(
            juce_vst3(&[0, 1, 255, 128], Some(&[85, 170])).unwrap(),
            nota
        );
        // A state from a Nota file stays as it is, and so does an opaque one.
        for state in [&nota[..], b"", b"other"] {
            assert_eq!(nota_state(ID, state).as_deref(), Some(state));
        }
        for state in [&b"PHST"[..], b"PHST\x01\0\0\0\0\0\0\0\0\0\0\0", b"PHST\x02"] {
            assert_eq!(nota_state(ID, state), None);
        }
        let vst2 = PluginId::Vst2(1);
        assert_eq!(nota_state(vst2, b"NDP2\x01bank"), None);
        assert_eq!(nota_state(vst2, b"NV2S").as_deref(), Some(&b"NV2S"[..]));
        let apple = PluginId::AppleLowPass;
        let list = b"bplist00";
        assert_eq!(nota_state(apple, list).as_deref(), Some(&list[..]));
    }
}
