// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Presentation keys and gesture phases follow Nota ea4778c2.

use std::collections::BTreeMap;

use ndms_session::{Command, DeviceId, LaunchSource, RackEdit, Stamp, TrackId};
use serde_json::{Value, json};

mod display;
pub(crate) use display::MacroFrame;

/// A validated movement on a phone. Mapped controls replace the default parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct PhoneMove {
    pub source: LaunchSource,
    pub value: f64,
    pub default: Option<ControlBinding>,
}

#[derive(Default)]
pub struct PhoneControls {
    /// MIDI Learn is on, with or without a target yet.
    pub learning: bool,
    pub pending: Option<String>,
    pub writing: bool,
    pub names: BTreeMap<(u8, Option<TrackId>), String>,
}

/// The name of a phone control, as Nota `PhoneControls.Name` writes it.
pub(crate) fn control_name(number: u8) -> String {
    match number {
        1..=8 => format!("Macro {number}"),
        20 => "XY ←→".into(),
        21 => "XY ↑↓".into(),
        30 => "Tilt ←→".into(),
        31 => "Tilt ↑↓".into(),
        _ => format!("Control {number}"),
    }
}

impl PhoneControls {
    fn mapped(&self, number: u8, track: Option<TrackId>) -> Option<(LaunchSource, &str)> {
        [track, None].into_iter().find_map(|scope| {
            let name = self.names.get(&(number, scope))?;
            Some((LaunchSource::Phone { number, scope }, name.as_str()))
        })
    }

    pub(crate) fn moves(
        &self,
        track: TrackId,
        kind: GestureKind,
        bindings: [Option<ControlBinding>; 2],
        values: [f64; 2],
    ) -> Vec<PhoneMove> {
        bindings
            .into_iter()
            .zip(values)
            .enumerate()
            .filter_map(|(i, (default, value))| {
                let (number, scope) = match kind {
                    GestureKind::Macro(index) if i == 0 => (index + 1, None),
                    GestureKind::Xy { axis, tilt } if axis == 0 || axis == i as u8 + 1 => {
                        (if tilt { 30 } else { 20 } + i as u8, Some(track))
                    }
                    _ => return None,
                };
                let mapped = self.mapped(number, scope).or_else(|| {
                    // An unassigned tilt axis drives the corresponding XY mapping.
                    (number >= 30)
                        .then(|| self.mapped(number - 10, scope))
                        .flatten()
                });
                let (source, default) = match mapped {
                    Some((source, _)) if self.pending.is_none() => (source, None),
                    _ => (LaunchSource::Phone { number, scope }, default),
                };
                Some(PhoneMove {
                    source,
                    default,
                    value: value.clamp(0.0, 1.0),
                })
            })
            .collect()
    }

    pub(crate) fn decorate(&self, packet: &mut Value, track: Option<TrackId>) {
        packet["auto"] = json!(self.writing);
        if packet["t"] == "mac" {
            let Some(knobs) = packet["k"].as_array_mut() else {
                return;
            };
            for number in 1..=8 {
                if let Some((_, name)) = self.mapped(number, None) {
                    knobs.resize_with(8, || json!({"map":null}));
                    knobs[usize::from(number - 1)]["map"] = json!(name);
                }
            }
        } else {
            for (i, key) in [(0, "x"), (1, "y")] {
                packet[key]["map"] = json!(self.mapped(20 + i, track).map(|(_, n)| n));
                packet[key]["tilt"] = json!(self.mapped(30 + i, track).map(|(_, n)| n));
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ControlBinding {
    DeviceParameter {
        device: DeviceId,
        parameter: usize,
        min: f64,
        max: f64,
    },
    RackMacro {
        device: DeviceId,
        index: usize,
    },
    CustomParameter {
        device: DeviceId,
        parameter: u32,
    },
    /// A parameter of the plug-in whose approved editor is loaded on the computer. That
    /// editor holds the value until the project saves it, so no session command sets it.
    HostedParameter {
        device: DeviceId,
        parameter: u32,
    },
}

impl ControlBinding {
    pub(crate) fn is_hosted(&self) -> bool {
        matches!(self, Self::HostedParameter { .. })
    }

    /// The edit this movement makes in the project, unless a plug-in editor holds the value.
    pub fn command(&self, normalized: f64) -> Option<Command> {
        let value = normalized.clamp(0.0, 1.0);
        Some(match *self {
            Self::DeviceParameter {
                device,
                parameter,
                min,
                max,
            } => Command::SetDeviceParameter {
                device,
                index: parameter,
                value: min + (max - min) * value,
            },
            Self::RackMacro { device, index } => Command::EditRack {
                rack: device,
                edit: RackEdit::SetMacro {
                    index,
                    value: Some(value),
                    name: None,
                },
            },
            Self::CustomParameter { device, parameter } => Command::SetCustomDeviceParameter {
                device,
                parameter_id: parameter,
                normalized: value as f32,
            },
            Self::HostedParameter { .. } => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ControlKnob {
    pub name: String,
    /// Not a number until a plug-in reports its value. The phone leaves that slot empty.
    pub normalized: f64,
    pub text: String,
    /// The range of a value that is printed in its own units instead of percent.
    pub units: Option<[f64; 2]>,
    pub automated: bool,
    pub binding: ControlBinding,
}

impl ControlKnob {
    /// A slot of an arranged page that holds nothing.
    pub fn empty(device: DeviceId) -> Self {
        Self {
            name: String::new(),
            normalized: f64::NAN,
            text: String::new(),
            units: None,
            automated: false,
            binding: ControlBinding::RackMacro {
                device,
                index: usize::MAX,
            },
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        matches!(
            self.binding,
            ControlBinding::RackMacro {
                index: usize::MAX,
                ..
            }
        )
    }

    /// The text of another value of this knob, such as the one under a finger.
    pub fn text_at(&self, normalized: f64) -> String {
        self.units.map_or_else(
            || percent(normalized),
            |range| value_text(&self.name, range, normalized),
        )
    }
}

pub fn percent(normalized: f64) -> String {
    format!("{} %", (normalized * 100.0).round_ties_even())
}

/// A built-in effect's value in the units its name tells, as Nota ControlParams.cs 146-175.
pub fn value_text(name: &str, [min, max]: [f64; 2], normalized: f64) -> String {
    let name = name.to_lowercase();
    let value = min + normalized * (max - min);
    let unit = min >= 0.0 && max <= 1.0001;
    // .NET rounds half away from zero here, `format!` to even.
    let tenths = |value: f64| (value * 10.0).round() / 10.0;
    if ["cutoff", "freq", "hp", "lp"]
        .iter()
        .any(|word| name.contains(word))
        || name.ends_with(" hz")
    {
        // A frequency from 0 to 1 is Auto Filter's sweep.
        let hz = if unit {
            30.0 * 600_f64.powf(normalized)
        } else {
            value
        };
        return if hz >= 1000.0 {
            format!("{:.1} kHz", tenths(hz / 1000.0))
        } else {
            format!("{} Hz", hz.round_ties_even())
        };
    }
    if name.contains("db") || (name.contains("gain") && !unit) {
        format!("{:.1} dB", tenths(value))
    } else if unit {
        percent(normalized)
    } else if max - min >= 20.0 && (value - value.round_ties_even()).abs() < 1e-3 {
        format!("{}", value.round_ties_even())
    } else {
        format!("{:.2}", (value * 100.0).round() / 100.0)
    }
}

#[derive(Clone, Debug)]
pub struct ControlPage {
    pub name: String,
    pub knobs: Vec<ControlKnob>,
}

impl ControlPage {
    /// The knob in this slot, once its value is known.
    pub(crate) fn knob(&self, index: usize) -> Option<&ControlKnob> {
        self.knobs
            .get(index)
            .filter(|knob| knob.normalized.is_finite())
    }
}

#[derive(Clone, Debug)]
pub struct ControlDevice {
    pub device: DeviceId,
    pub name: String,
    pub pages: Vec<ControlPage>,
}

#[derive(Clone, Debug)]
pub struct TrackControls {
    pub track: TrackId,
    pub devices: Vec<ControlDevice>,
    pub xy: Option<(String, [ControlKnob; 2])>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DisplayDevice {
    Instrument(&'static str),
    Audio(&'static str),
    Color { pre_enabled: bool },
    Midi(&'static str),
}

#[derive(Clone, Debug)]
pub struct DisplayProfile {
    pub kind: DisplayDevice,
    /// The picture of each page, by the number of the page that it was drawn for.
    pub pictures: Vec<Option<usize>>,
    /// Parameters on no page, which a picture can still show.
    pub unpaged: Vec<ControlKnob>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayReadback {
    ForgeElapsed(std::time::Duration),
    GainReduction(u8),
    ReverbTail([Option<u8>; 64]),
    /// An instrument's output in whole dB, in equal steps of pitch from 20 Hz to 20 kHz.
    Spectrum([i8; 64]),
    MidiNotes {
        input: Option<u8>,
        output: Option<u8>,
    },
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) stamp: Option<Stamp>,
    pub(crate) tracks: Vec<TrackControls>,
    pub(crate) displays: BTreeMap<DeviceId, DisplayProfile>,
    pub(crate) readbacks: BTreeMap<DeviceId, DisplayReadback>,
}

impl Catalog {
    pub(crate) fn on_track(&self, track: Option<TrackId>) -> Option<&TrackControls> {
        self.tracks
            .iter()
            .find(|controls| Some(controls.track) == track)
    }

    fn offers(&self, binding: &ControlBinding) -> bool {
        self.tracks.iter().any(|track| {
            let pages = track.devices.iter().flat_map(|device| &device.pages);
            let pair = track.xy.iter().flat_map(|(_, pair)| pair);
            (pages.flat_map(|page| &page.knobs).chain(pair)).any(|knob| knob.binding == *binding)
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Cursor {
    pub(crate) device: usize,
    pub(crate) page: usize,
}

impl Cursor {
    pub(crate) fn page(self, controls: &TrackControls) -> Option<&ControlPage> {
        controls.devices.get(self.device)?.pages.get(self.page)
    }

    pub(crate) fn valid(self, controls: &TrackControls) -> Self {
        if self.page(controls).is_some() {
            self
        } else {
            Self::default()
        }
    }

    pub(crate) fn choose(
        self,
        controls: &TrackControls,
        kind: &str,
        index: i32,
        paged: bool,
    ) -> Self {
        let current = self.valid(controls);
        if index < 0 && matches!(kind, "deviceAt" | "pageAt") {
            return current;
        }
        let value = match kind {
            "deviceAt" if !paged => controls
                .devices
                .iter()
                .enumerate()
                .flat_map(|(device, row)| {
                    (0..row.pages.len()).map(move |page| Self { device, page })
                })
                .nth(index.max(0) as usize)
                .unwrap_or(current),
            "deviceAt" => Self {
                device: index.max(0) as usize,
                page: 0,
            },
            "pageAt" => Self {
                page: index.max(0) as usize,
                ..current
            },
            "device" => Self {
                device: current
                    .device
                    .saturating_add_signed(index.signum() as isize),
                page: 0,
            },
            "page" => Self {
                page: current.page.saturating_add_signed(index.signum() as isize),
                ..current
            },
            _ => current,
        };
        if value.device == current.device && (kind == "device" || (kind == "deviceAt" && paged)) {
            return current;
        }
        if value.page(controls).is_some() {
            value
        } else {
            current
        }
    }

    pub(crate) fn wire_index(self, controls: &TrackControls, paged: bool) -> usize {
        if paged {
            self.device
        } else {
            controls
                .devices
                .iter()
                .take(self.device)
                .map(|device| device.pages.len())
                .sum::<usize>()
                + self.page
        }
    }

    pub(crate) fn macros(
        self,
        tracks: &Catalog,
        track: Option<TrackId>,
        paged: bool,
        held: &Held,
    ) -> Value {
        let Some(controls) = tracks.on_track(track) else {
            return json!({"t":"mac","id":track.map_or(json!(0), |id| json!(id)),"di":0,"devs":[],"pg":0,"pgs":[],"k":[]});
        };
        let current = self.valid(controls);
        let page = current.page(controls);
        let knobs: Vec<_> = page.map_or_else(Vec::new, |page| {
            (0..8)
                .map(|i| {
                    let Some(knob) = page.knob(i) else {
                        return json!({"map":null});
                    };
                    let (value, text) = held.reading(knob);
                    json!({"n":knob.name,"v":value,"txt":text,"a":knob.automated,"map":null})
                })
                .collect()
        });
        let devices: Vec<_> = if paged {
            controls
                .devices
                .iter()
                .map(|device| device.name.clone())
                .collect()
        } else {
            controls
                .devices
                .iter()
                .flat_map(|device| {
                    (0..device.pages.len()).map(|index| {
                        if device.pages.len() == 1 {
                            device.name.clone()
                        } else {
                            format!("{} · {}/{}", device.name, index + 1, device.pages.len())
                        }
                    })
                })
                .collect()
        };
        let mut packet = json!({"t":"mac","id":track,"di":current.wire_index(controls, paged),"devs":devices,"k":knobs});
        if paged {
            packet["pg"] = json!(current.page);
            packet["pgs"] = json!(
                controls
                    .devices
                    .get(current.device)
                    .into_iter()
                    .flat_map(|device| device.pages.iter())
                    .map(|page| &page.name)
                    .collect::<Vec<_>>()
            );
        }
        packet
    }

    pub(crate) fn shown_device(
        self,
        tracks: &Catalog,
        track: TrackId,
    ) -> Option<(DeviceId, DisplayDevice)> {
        let controls = tracks.on_track(Some(track))?;
        let device = controls.devices.get(self.valid(controls).device)?.device;
        Some((device, tracks.displays.get(&device)?.kind))
    }

    pub(crate) fn display(
        self,
        tracks: &Catalog,
        track: Option<TrackId>,
        generation: u64,
        gesture: Option<&Gesture>,
        track_level: f64,
    ) -> MacroFrame {
        let controls = tracks.on_track(track);
        let current = controls.map_or(Self::default(), |controls| self.valid(controls));
        let page = controls.and_then(|controls| {
            let device = controls.devices.get(current.device)?;
            let page = device.pages.get(current.page)?;
            let readback = tracks.readbacks.get(&device.device);
            let picture = tracks.displays.get(&device.device).and_then(|profile| {
                display::Picture::for_device(profile, device, current.page, readback, track_level)
            });
            let overlay =
                gesture.and_then(|gesture| gesture.overlay(tracks.stamp?, controls.track, page));
            Some(display::Page::new(
                &device.name,
                page,
                picture,
                overlay,
                readback,
            ))
        });
        MacroFrame::new(track, generation, current, page)
    }

    pub(crate) fn matches_page(
        self,
        controls: &TrackControls,
        expected: (Option<usize>, Option<usize>),
        paged: bool,
    ) -> bool {
        let cursor = self.valid(controls);
        expected
            .0
            .is_none_or(|device| device == cursor.wire_index(controls, paged))
            && (!paged || expected.1.is_none_or(|page| page == cursor.page))
    }
}

/// The values under every finger, which the project takes on release. Nota's own phones see them
/// at once, since there each step is written (RemoteHub.Apply.cs 160-230).
#[derive(Default)]
pub(crate) struct Held(Vec<(ControlBinding, f64)>);

impl Held {
    pub(crate) fn new(moves: Vec<PhoneMove>) -> Self {
        let own = |step: PhoneMove| Some((step.default?, step.value));
        Self(moves.into_iter().filter_map(own).collect())
    }

    fn reading(&self, knob: &ControlKnob) -> (f64, String) {
        let held = self.0.iter().rev();
        let mut held = held.filter(|(binding, _)| *binding == knob.binding);
        held.next().map_or_else(
            || (rounded(knob.normalized), knob.text.clone()),
            |&(_, value)| (rounded(value), knob.text_at(value)),
        )
    }
}

pub(crate) fn xy(tracks: &Catalog, track: Option<TrackId>, held: &Held) -> Value {
    let pair = tracks.on_track(track).and_then(|track| track.xy.as_ref());
    let axis = |index: usize| {
        let Some((device, knobs)) = pair else {
            return json!({"map":null,"tilt":null});
        };
        let knob = &knobs[index];
        let (value, text) = held.reading(knob);
        json!({"n":knob.name,"d":device,"v":value,"txt":text,"map":null,"tilt":null})
    };
    json!({"t":"xy","id":track,"ok":pair.is_some(),"auto":false,"x":axis(0),"y":axis(1)})
}

fn rounded(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GestureKind {
    Macro(u8),
    Xy { axis: u8, tilt: bool },
}

/// A finger on a control. It keeps the parameters it started on through edits elsewhere, as Nota
/// RemoteHub.Apply.cs 175-196 does.
pub(crate) struct Gesture {
    generation: u64,
    track: TrackId,
    kind: GestureKind,
    bindings: [Option<ControlBinding>; 2],
    live: [f64; 2],
}

impl Gesture {
    pub(crate) fn new(
        stamp: Stamp,
        track: TrackId,
        kind: GestureKind,
        bindings: [Option<ControlBinding>; 2],
        live: [f64; 2],
    ) -> Self {
        Self {
            generation: stamp.generation,
            track,
            kind,
            bindings,
            live,
        }
    }

    /// Whether this is the same touch, and the project still has what it holds.
    pub(crate) fn update(
        &mut self,
        stamp: Stamp,
        controls: &Catalog,
        (track, kind): (TrackId, GestureKind),
        live: [f64; 2],
    ) -> bool {
        let same = (self.track, self.kind) == (track, kind) && self.available(stamp, controls);
        if same {
            self.live = live;
        }
        same
    }

    pub(crate) fn available(&self, stamp: Stamp, controls: &Catalog) -> bool {
        // A revision made in this very tick has no catalog yet. The session refuses a lost device.
        let offered = |binding| controls.stamp != Some(stamp) || controls.offers(binding);
        self.generation == stamp.generation && self.bindings.iter().flatten().all(offered)
    }

    pub(crate) fn held(&self) -> ((TrackId, GestureKind), [f64; 2]) {
        ((self.track, self.kind), self.live)
    }

    /// What the finger holds now.
    pub(crate) fn moves(&self, stamp: Stamp, phone: &PhoneControls) -> Vec<PhoneMove> {
        if self.generation != stamp.generation {
            return Vec::new();
        }
        phone.moves(self.track, self.kind, self.bindings.clone(), self.live)
    }

    fn overlay(&self, stamp: Stamp, track: TrackId, page: &ControlPage) -> Option<String> {
        let GestureKind::Macro(index) = self.kind else {
            return None;
        };
        let knob = page.knobs.get(usize::from(index))?;
        (self.generation == stamp.generation
            && self.track == track
            && self.bindings[0].as_ref() == Some(&knob.binding))
        .then(|| {
            format!(
                "{} {}",
                knob.name,
                knob.text_at(self.live[0].clamp(0.0, 1.0))
            )
        })
    }

    /// The project edits of the finished move.
    pub(crate) fn finish(self) -> Vec<Command> {
        let ends = self.bindings.into_iter().zip(self.live);
        ends.filter_map(|(binding, value)| binding?.command(value))
            .collect()
    }

    pub(crate) fn bindings(&self) -> [Option<ControlBinding>; 2] {
        self.bindings.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;

    fn profile(kind: DisplayDevice, authored_pages: usize) -> DisplayProfile {
        DisplayProfile {
            kind,
            pictures: (0..authored_pages).map(Some).collect(),
            unpaged: vec![],
        }
    }

    fn decode(packet: Value) -> Vec<u8> {
        assert_eq!(
            (packet["w"].as_u64(), packet["h"].as_u64()),
            (Some(128), Some(48))
        );
        assert_eq!(packet["enc"], "rle4");
        let dots: Vec<_> = STANDARD
            .decode(packet["f"].as_str().unwrap())
            .unwrap()
            .into_iter()
            .flat_map(|run| std::iter::repeat_n(run & 15, usize::from(run >> 4) + 1))
            .collect();
        assert_eq!(dots.len(), 128 * 48);
        dots
    }

    #[test]
    fn f0808_held_knob_cannot_write_to_a_reordered_parameter() {
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39, "tracks": [{"type": 1, "devices": [{
                        "builtinKind": 0, "params": [1.0, 2.0, 100.0, 0.0, 0.7]
                    }]}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let device = session
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        let cursor = Cursor::default();
        let page = |name: &str, parameter, min, max| ControlPage {
            name: name.into(),
            knobs: vec![ControlKnob {
                name: name.into(),
                normalized: 0.5,
                text: String::new(),
                units: None,
                automated: true,
                binding: ControlBinding::DeviceParameter {
                    device,
                    parameter,
                    min,
                    max,
                },
            }],
        };
        let mut controls = TrackControls {
            track,
            devices: vec![ControlDevice {
                device,
                name: "EQ-8".into(),
                pages: vec![
                    page("Freq", 2, 20.0, 20_000.0),
                    page("Gain", 3, -30.0, 30.0),
                ],
            }],
            xy: None,
        };
        let bindings = |controls: &TrackControls| {
            [
                Some(
                    cursor
                        .page(controls)
                        .unwrap()
                        .knobs
                        .first()
                        .unwrap()
                        .binding
                        .clone(),
                ),
                None,
            ]
        };
        let stamp = session.stamp();
        let kind = GestureKind::Macro(0);
        let mut held = Gesture::new(stamp, track, kind, bindings(&controls), [0.5, 0.0]);
        controls.devices[0].pages.swap(0, 1);
        let current = bindings(&controls);
        let catalog = Catalog {
            stamp: Some(stamp),
            tracks: vec![controls.clone()],
            ..Catalog::default()
        };
        assert!(
            held.overlay(stamp, track, &controls.devices[0].pages[0])
                .is_none()
        );
        let before = session.document().manifest().clone();
        // Nota RemoteHub.Apply.cs 175-183: the touch keeps the parameter it started on.
        assert!(held.update(stamp, &catalog, (track, kind), [0.75, 0.0]));
        assert!(matches!(
            held.finish()[..],
            [Command::SetDeviceParameter { index: 2, .. }]
        ));
        let mut lost = Gesture::new(stamp, track, kind, current.clone(), [0.5, 0.0]);
        let emptied = Catalog {
            stamp: Some(stamp),
            ..Catalog::default()
        };
        assert!(!lost.update(stamp, &emptied, (track, kind), [0.75, 0.0]));

        let held = Gesture::new(stamp, track, kind, current, [0.75, 0.0]);
        session.apply(stamp, &held.finish()).unwrap();
        let params = &session.document().manifest()["tracks"][0]["devices"][0]["params"];
        assert_eq!(params[2], 100.0);
        assert_eq!(params[3], 15.0);
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), before);
    }

    #[test]
    fn f0808_forge_packet_draws_shaper_and_stage_controls_by_parameter_name() {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39, "tracks": [{"type": 1, "devices": [{"builtinKind": 17}]}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let device = session
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        let knob = |index, name: &str, normalized| ControlKnob {
            name: name.into(),
            normalized,
            text: String::new(),
            units: None,
            automated: false,
            binding: ControlBinding::DeviceParameter {
                device,
                parameter: index,
                min: 0.0,
                max: 1.0,
            },
        };
        let mut catalog = Catalog {
            tracks: vec![TrackControls {
                track,
                devices: vec![ControlDevice {
                    device,
                    name: "Renamed".into(),
                    pages: vec![
                        ControlPage {
                            name: "Page 1".into(),
                            knobs: vec![knob(0, "Amount", 0.0), knob(4, "Bias", 0.5)],
                        },
                        ControlPage {
                            name: "Page 2".into(),
                            knobs: vec![knob(18, "S3 Out", 0.5)],
                        },
                        ControlPage {
                            name: "Page 3".into(),
                            knobs: vec![knob(11, "S1 Drive", 1.0)],
                        },
                    ],
                }],
                xy: None,
            }],
            displays: BTreeMap::from([(device, profile(DisplayDevice::Audio("forge"), 2))]),
            ..Catalog::default()
        };
        let packet = |catalog: &Catalog, page| {
            let packet = Cursor { device: 0, page }
                .display(catalog, Some(track), 41, None, 0.0)
                .packet(12);
            assert_eq!(packet["t"], "led");
            assert_eq!(packet["pg"], page);
            assert_eq!(packet["bpp"], 4);
            assert_eq!(packet["g"], 41);
            assert_eq!(packet["seq"], 12);
            decode(packet)
        };
        let shaper = packet(&catalog, 0);
        assert_eq!(shaper[8 * 128 + 1], 2, "transfer box reaches above plot");
        assert_eq!(shaper[9 * 128 + 39], 13, "upper endpoint of transfer");
        assert!(
            shaper
                .chunks_exact(128)
                .skip(9)
                .any(|row| row[47..].contains(&9)),
            "shaped sine beside the transfer"
        );

        let stages = packet(&catalog, 1);
        assert_eq!(
            stages[10 * 128 + 2],
            10,
            "S1 Drive can come from another page"
        );
        assert_eq!(stages[10 * 128 + 92], 0, "S3 Out fills only half its slot");
        assert_eq!(stages[39 * 128 + 92], 10, "S3 Out has its named position");
        assert_ne!(&packet(&catalog, 2)[8 * 128..], &stages[8 * 128..]);

        let device = &mut catalog.tracks[0].devices[0];
        device.pages[0].knobs[0].normalized = 1.0;
        let driven = packet(&catalog, 0);
        assert_eq!(&shaper[..8 * 128], &driven[..8 * 128]);
        assert_ne!(&shaper[9 * 128..], &driven[9 * 128..]);
        assert_eq!(packet(&catalog, 1), stages);
    }

    #[test]
    fn f0808_macro_led_changes_picture_and_header_from_the_active_device_page_and_gesture() {
        let session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1,"devices":[{"builtinKind":7},{"builtinKind":2},{"builtinKind":5}]}]
        })).unwrap());
        let track = session.track_id(0).unwrap();
        let stamp = session.stamp();
        let filter = session
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        let reverb = session
            .device_id(track, ndms_session::DeviceKind::Audio, 1)
            .unwrap();
        let other = session
            .device_id(track, ndms_session::DeviceKind::Audio, 2)
            .unwrap();
        let knob = |id, index, name: &str, normalized| ControlKnob {
            name: name.into(),
            normalized,
            text: format!("{:.0}%", normalized * 100.0),
            units: None,
            automated: false,
            binding: ControlBinding::DeviceParameter {
                device: id,
                parameter: index,
                min: 0.0,
                max: 1.0,
            },
        };
        let page = |name: &str, knobs| ControlPage {
            name: name.into(),
            knobs,
        };
        let device = |id, pages| ControlDevice {
            device: id,
            name: "Same user display name".into(),
            pages,
        };
        let mut catalog = Catalog {
            stamp: Some(stamp),
            tracks: vec![TrackControls {
                track,
                xy: None,
                devices: vec![
                    device(
                        filter,
                        vec![
                            page(
                                "Main",
                                vec![knob(filter, 0, "Freq", 0.35), knob(filter, 1, "Res", 0.45)],
                            ),
                            page(
                                "More",
                                vec![
                                    knob(filter, 2, "LFO Rate", 0.35),
                                    knob(filter, 3, "LFO Amt", 0.45),
                                ],
                            ),
                        ],
                    ),
                    device(
                        reverb,
                        vec![page(
                            "Main",
                            vec![
                                knob(reverb, 0, "Decay", 0.35),
                                knob(reverb, 1, "HF Damp", 0.45),
                            ],
                        )],
                    ),
                    device(
                        other,
                        vec![page(
                            "Main",
                            vec![knob(other, 0, "Freq", 0.35), knob(other, 1, "Res", 0.45)],
                        )],
                    ),
                ],
            }],
            readbacks: BTreeMap::new(),
            displays: BTreeMap::from([
                (filter, profile(DisplayDevice::Audio("auto-filter"), 2)),
                (reverb, profile(DisplayDevice::Audio("reverb"), 1)),
            ]),
        };
        let frame = |catalog: &Catalog, device, page| {
            decode(
                Cursor { device, page }
                    .display(catalog, Some(track), stamp.generation, None, 0.0)
                    .packet(1),
            )
        };
        let main = frame(&catalog, 0, 0);
        assert_eq!(&main[..7 * 128], &frame(&catalog, 1, 0)[..7 * 128]);
        assert_eq!(main[16 * 128 + 8], 13);
        assert_eq!(main[39 * 128 + 112], 13);
        assert_ne!(&main[8 * 128..], &frame(&catalog, 1, 0)[8 * 128..]);
        assert_ne!(&main[8 * 128..], &frame(&catalog, 0, 1)[8 * 128..]);
        let dry = frame(&catalog, 1, 0);
        catalog
            .readbacks
            .insert(reverb, DisplayReadback::ReverbTail([Some(18); 64]));
        let measured = frame(&catalog, 1, 0);
        assert_eq!(measured[28 * 128 + 112], 9);
        assert_ne!(&dry[8 * 128..], &measured[8 * 128..]);
        assert_eq!(frame(&catalog, 0, 0), main);
        let fallback = frame(&catalog, 2, 0);
        assert_eq!(fallback[29 * 128 + 2], 1);
        assert_eq!(fallback[30 * 128 + 2], 10);
        catalog.tracks[0].devices[0].pages[0].knobs[0].normalized = 0.7;
        let changed = frame(&catalog, 0, 0);
        assert_ne!(&main[8 * 128..], &changed[8 * 128..]);

        let binding = catalog.tracks[0].devices[0].pages[0].knobs[0]
            .binding
            .clone();
        let mut gesture = Gesture::new(
            stamp,
            track,
            GestureKind::Macro(0),
            [Some(binding), None],
            [0.55, 0.0],
        );
        let turning = |gesture: &Gesture| {
            decode(
                Cursor::default()
                    .display(&catalog, Some(track), stamp.generation, Some(gesture), 0.0)
                    .packet(1),
            )
        };
        let first = turning(&gesture);
        assert_eq!(&first[..128], &[13; 128]);
        assert_eq!(&first[8 * 128..], &changed[8 * 128..]);
        assert!(gesture.update(stamp, &catalog, (track, GestureKind::Macro(0)), [0.89, 0.0]));
        assert_ne!(&first[..7 * 128], &turning(&gesture)[..7 * 128]);
        let other_page = Cursor { device: 0, page: 1 }.display(
            &catalog,
            Some(track),
            stamp.generation,
            Some(&gesture),
            0.0,
        );
        assert_eq!(decode(other_page.packet(1)), frame(&catalog, 0, 1));
    }
}
