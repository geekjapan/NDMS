// SPDX-License-Identifier: AGPL-3.0-only
// MiniLab pairing adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_io::MidiPortInfo;

use crate::midi_monitor::mapping::Port;

pub(in crate::midi_monitor) const MINILAB_MAIN: &str = "arturia.minilab-3";
pub(in crate::midi_monitor) const MINILAB_MCU: &str = "arturia.minilab-3-mcu";
pub(super) const KEYLAB_MCU: &str = "arturia.keylab-essential-61-mk3";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Main,
    Mcu,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Endpoint<'a> {
    role: Role,
    client: Option<&'a str>,
}

fn decimal(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn endpoint(name: &str) -> Option<Endpoint<'_>> {
    let (mut name, mut client) = (name, None);
    if let Some((base, suffix)) = name.rsplit_once(' ') {
        if let Some((id, port)) = suffix.split_once(':') {
            if !decimal(id) || !decimal(port) {
                return None;
            }
            name = base;
            client = Some(id);
        } else if decimal(suffix) && !matches!(base, "minilab" | "minilab 3:minilab") {
            name = base;
        }
    }
    if client.is_some() {
        name = name
            .strip_prefix("minilab 3:")
            .or_else(|| name.strip_prefix("minilab3:"))
            .unwrap_or(name);
    }
    let role = match (name, client) {
        ("minilab 3" | "minilab3", None)
        | ("minilab 3 midi" | "minilab3 midi", _)
        | ("minilab 3 midi 1" | "minilab3 midi 1", Some(_)) => Role::Main,
        ("minilab 3 mcu" | "minilab3 mcu" | "minilab 3 mcu/hui" | "minilab3 mcu/hui", _)
        | ("midiin3 (minilab 3)" | "midiin3 (minilab3)", None) => Role::Mcu,
        _ => return None,
    };
    Some(Endpoint { role, client })
}

pub(super) fn is_minilab_wheel(name: &str, channel: u8, number: u8) -> bool {
    channel == 0
        && matches!(number, 28 | 29)
        && endpoint(&name.to_ascii_lowercase()).is_some_and(|port| port.role == Role::Main)
}

pub(super) fn is_minilab_mcu(name: &str) -> bool {
    endpoint(name).is_some_and(|port| port.role == Role::Mcu)
}

pub(super) fn is_keylab_mcu(name: &str) -> bool {
    matches!(
        name,
        "kl essential 61 mk3 mcu/hui" | "keylab essential 61 mk3 mcu/hui"
    )
}

pub(in crate::midi_monitor) fn paired_minilab(main: &Port, ports: &[MidiPortInfo]) -> Option<Port> {
    let name = main.name.to_ascii_lowercase();
    let main_endpoint = endpoint(&name).filter(|port| port.role == Role::Main)?;
    let mut selected = None;
    let mut companion = None;
    for port in ports {
        let name = port.name.to_ascii_lowercase();
        let Some(endpoint) = endpoint(&name).filter(|port| port.client == main_endpoint.client)
        else {
            continue;
        };
        let candidate = match endpoint.role {
            Role::Main => &mut selected,
            Role::Mcu => &mut companion,
        };
        if candidate.replace(port).is_some() {
            return None;
        }
    }
    let selected = selected?;
    if selected.id != main.id || selected.name != main.name {
        return None;
    }
    companion
        .filter(|companion| companion.id != main.id)
        .map(Port::from)
}

pub(in crate::midi_monitor) fn minilab_main_output(
    source: &Port,
    destination: &Port,
    inputs: &[MidiPortInfo],
    outputs: &[MidiPortInfo],
) -> bool {
    let name = source.name.to_ascii_lowercase();
    let Some(main) = endpoint(&name).filter(|endpoint| endpoint.role == Role::Main) else {
        return false;
    };
    let unique = |selected: &Port, ports: &[MidiPortInfo]| {
        let mut candidates = ports
            .iter()
            .filter(|port| endpoint(&port.name.to_ascii_lowercase()) == Some(main));
        candidates
            .next()
            .is_some_and(|port| port.id == selected.id && port.name == selected.name)
            && candidates.next().is_none()
    };
    unique(source, inputs) && unique(destination, outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(id: i32, name: &str) -> MidiPortInfo {
        MidiPortInfo {
            id,
            name: name.into(),
        }
    }

    #[test]
    fn f1055_minilab_main_output_requires_a_unique_approved_main_endpoint() {
        let input = port(1, "MiniLab 3 MIDI");
        let output = port(2, "MiniLab 3 MIDI");
        let companion = port(3, "MiniLab 3 MCU/HUI");
        let only_input = std::slice::from_ref(&input);
        let approved =
            |destination: &MidiPortInfo, inputs: &[MidiPortInfo], outputs: &[MidiPortInfo]| {
                minilab_main_output(
                    &Port::from(&input),
                    &Port::from(destination),
                    inputs,
                    outputs,
                )
            };
        assert!(approved(
            &output,
            only_input,
            &[output.clone(), companion.clone()]
        ));
        assert!(!approved(
            &companion,
            only_input,
            &[output.clone(), companion.clone()]
        ));
        assert!(!approved(&output, only_input, &[]));
        assert!(!approved(
            &output,
            only_input,
            &[output.clone(), port(4, "MiniLab 3 MIDI 2")]
        ));
        assert!(!approved(
            &output,
            &[input.clone(), port(5, "MiniLab3 MIDI 2")],
            std::slice::from_ref(&output)
        ));
        let input = port(6, "MiniLab3 MIDI 1 41:0");
        let output = port(7, "MiniLab 3 MIDI 41:1");
        let other_client = port(8, "MiniLab 3 MIDI 42:1");
        assert!(minilab_main_output(
            &Port::from(&input),
            &Port::from(&output),
            std::slice::from_ref(&input),
            &[output.clone(), other_client.clone()]
        ));
        assert!(!minilab_main_output(
            &Port::from(&input),
            &Port::from(&other_client),
            &[input],
            &[output, other_client.clone()]
        ));
    }

    #[test]
    fn f1055_minilab_pairing_rejects_ambiguity_and_cross_client_ports() {
        let main = port(1, "MiniLab 3 MIDI");
        let mcu = port(2, "MIDIIN3 (MiniLab3)");
        assert_eq!(
            paired_minilab(&Port::from(&main), &[main.clone(), mcu.clone()]),
            Some(Port::from(&mcu))
        );
        assert_eq!(
            paired_minilab(
                &Port::from(&main),
                &[main.clone(), mcu.clone(), port(3, "MiniLab 3 MIDI 2")]
            ),
            None
        );
        assert_eq!(
            paired_minilab(
                &Port::from(&main),
                &[main.clone(), mcu.clone(), port(3, "MiniLab 3 MCU/HUI")]
            ),
            None
        );
        assert_eq!(paired_minilab(&Port::from(&main), &[mcu]), None);
        let main = port(4, "MiniLab3:MiniLab3 MIDI 1 42:0");
        let mcu = port(5, "MiniLab 3:MiniLab 3 MCU/HUI 42:3");
        let other = port(6, "MiniLab 3 MCU/HUI 43:3");
        assert_eq!(
            paired_minilab(
                &Port::from(&main),
                &[main.clone(), mcu.clone(), other.clone()]
            ),
            Some(Port::from(&mcu))
        );
        assert_eq!(paired_minilab(&Port::from(&main), &[main, other]), None);
    }
}
