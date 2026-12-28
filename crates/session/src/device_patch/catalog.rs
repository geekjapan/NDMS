// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DeviceBlocks.cs and CustomDeviceService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_custom::{
    Kind,
    intrinsics::{self, Intrinsic, Rate},
};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Control,
    Audio,
    Midi,
}

impl Signal {
    pub fn name(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Audio => "audio",
            Self::Midi => "midi",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Port {
    pub name: &'static str,
    pub signal: Signal,
    pub default: Option<f64>,
}

impl Port {
    fn text(&self) -> String {
        let text = format!("{}: {}", self.name, self.signal.name());
        match self.default {
            Some(value) => format!("{text} = {value}"),
            None => text,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Operation {
    AudioIn,
    AudioOut,
    Gain,
    Delay,
    MidiIn,
    MidiOut,
    VoiceNote,
    Parameter,
    Number,
    Formula,
    Script,
    Intrinsic(&'static Intrinsic),
}

pub(super) struct Definition {
    pub key: String,
    pub operation: Operation,
    pub(super) title: &'static str,
    group: String,
    description: &'static str,
    pub inputs: Vec<Port>,
    pub outputs: Vec<Port>,
}

pub(super) fn kind(key: &str) -> Result<Kind, String> {
    match key {
        "audioEffect" => Ok(Kind::Audio),
        "midiEffect" => Ok(Kind::Midi),
        "instrument" => Ok(Kind::Instrument),
        _ => Err("kind is audioEffect, midiEffect or instrument".into()),
    }
}

pub fn list(kind_name: &str) -> Result<Value, String> {
    Ok(json!(
        definitions(kind(kind_name)?)
            .into_iter()
            .map(|entry| json!({
                "type": entry.key,
                "title": entry.title,
                "group": entry.group,
                "description": entry.description,
                "inputs": entry.inputs.iter().map(Port::text).collect::<Vec<_>>(),
                "outputs": entry.outputs.iter().map(Port::text).collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>()
    ))
}

pub(super) fn definitions(kind: Kind) -> Vec<Definition> {
    use Operation::*;
    use Signal::*;

    const ENDS: &str = "In and out";
    const VALUES: &str = "Values";
    let port = |name, signal| Port {
        name,
        signal,
        default: None,
    };
    let with_default = |name, value| Port {
        name,
        signal: Control,
        default: Some(value),
    };
    let mut result = Vec::new();
    let mut add = |key: &str, operation, title, group: &str, description, inputs, outputs| {
        result.push(Definition {
            key: key.into(),
            operation,
            title,
            group: group.into(),
            description,
            inputs,
            outputs,
        });
    };
    if kind == Kind::Audio {
        add(
            "audio.in",
            AudioIn,
            "Audio in",
            ENDS,
            "The sound coming into the device.",
            vec![],
            vec![port("out", Audio)],
        );
    }
    if kind == Kind::Instrument {
        add(
            "voice.note",
            VoiceNote,
            "Note",
            ENDS,
            "The note a voice plays: pitch, hz, velocity, gate, pressure, slide.",
            vec![],
            ["pitch", "hz", "velocity", "gate", "pressure", "slide"]
                .map(|name| port(name, Control))
                .to_vec(),
        );
    }
    if kind == Kind::Midi {
        add(
            "midi.in",
            MidiIn,
            "Notes in",
            ENDS,
            "Each note coming into the device: the note, its pitch and velocity.",
            vec![],
            vec![
                port("note", Midi),
                port("pitch", Control),
                port("velocity", Control),
            ],
        );
        add(
            "midi.out",
            MidiOut,
            "Notes out",
            ENDS,
            "Send the note, with the pitch, velocity and delay (in samples) wired to it.",
            vec![
                port("note", Midi),
                port("pitch", Control),
                port("velocity", Control),
                with_default("delay", 0.0),
            ],
            vec![],
        );
    } else {
        let (title, description) = if kind == Kind::Instrument {
            ("Voice out", "The sound each voice plays.")
        } else {
            ("Audio out", "The sound the device plays.")
        };
        add(
            "audio.out",
            AudioOut,
            title,
            ENDS,
            description,
            vec![port("in", Audio)],
            vec![],
        );
        add(
            "audio.gain",
            Gain,
            "Gain",
            ENDS,
            "The input times an amount.",
            vec![port("in", Audio), with_default("amount", 1.0)],
            vec![port("out", Audio)],
        );
    }
    add(
        "param.out",
        Parameter,
        "Parameters",
        VALUES,
        "The device's parameters, one output each. Its outputs are the patch's parameter ids.",
        vec![],
        vec![],
    );
    add(
        "value.number",
        Number,
        "Number",
        VALUES,
        "A fixed number.",
        vec![],
        vec![port("out", Control)],
    );
    add(
        "formula",
        Formula,
        "Formula",
        VALUES,
        "A few lines of DSP script over the box's inputs. Its ports are its own \"inputs\" and \"outputs\".",
        vec![],
        vec![],
    );
    add(
        "script",
        Script,
        "Script",
        VALUES,
        "The whole script of a device written as code. A patch with a script box has nothing else.",
        vec![],
        vec![],
    );
    if kind != Kind::Midi {
        add(
            "audio.delay",
            Delay,
            "Delay 1 sample",
            VALUES,
            "The input one sample later: a wire may loop back through it.",
            vec![port("in", Audio)],
            vec![port("out", Audio)],
        );
    }

    for intrinsic in intrinsics::all() {
        if !intrinsic.is_supported()
            || intrinsic.kinds & (1 << kind as u8) == 0
            || intrinsic.name.starts_with("sample")
            || (kind == Kind::Midi && intrinsic.rate == Rate::Sample)
            || (kind != Kind::Midi && intrinsic.rate == Rate::Event)
            || intrinsic.rate == Rate::Block
        {
            continue;
        }
        let prefix = match (intrinsic.family, kind) {
            ("voice", Kind::Instrument) => "voice",
            ("midi", Kind::Midi) => "midi",
            ("taps", Kind::Audio | Kind::Instrument) => "tap",
            ("testing" | "midi" | "voice" | "taps", _) => continue,
            (_, Kind::Midi) => "control",
            _ => "audio",
        };
        let stereo =
            kind != Kind::Midi && intrinsic.args.first().is_some_and(|arg| arg.name == "x");
        let signal = if stereo { Audio } else { Control };
        let inputs = intrinsic
            .args
            .iter()
            .enumerate()
            .map(|(index, arg)| Port {
                name: arg.name,
                signal: if index == 0 { signal } else { Control },
                default: arg.default,
            })
            .collect();
        let outlets: &[&str] = if intrinsic.outputs == 1 {
            &["out"]
        } else {
            &["out1", "out2", "out3"][..usize::from(intrinsic.outputs)]
        };
        add(
            &format!("{prefix}.{}", intrinsic.name),
            Intrinsic(intrinsic),
            intrinsic.name,
            &format!("Library · {}", intrinsic.family),
            intrinsic.description,
            inputs,
            outlets.iter().map(|&name| port(name, signal)).collect(),
        );
    }
    result
}
