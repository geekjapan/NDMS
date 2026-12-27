// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Presentation keys and gesture phases follow Nota ea4778c2.

use ndms_session::{Command, DeviceId, ProjectSession, RackEdit, Stamp, TrackId};
use serde_json::{Value, json};

mod display;
pub(crate) use display::MacroFrame;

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
}

impl ControlBinding {
    fn command(&self, normalized: f64) -> Command {
        let value = normalized.clamp(0.0, 1.0);
        match *self {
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
        }
    }
}

#[derive(Clone, Debug)]
pub struct ControlKnob {
    pub name: String,
    pub normalized: f64,
    pub text: String,
    pub automated: bool,
    pub binding: ControlBinding,
}

#[derive(Clone, Debug)]
pub struct ControlPage {
    pub name: String,
    pub knobs: Vec<ControlKnob>,
}

#[derive(Clone, Debug)]
pub struct ControlDevice {
    pub name: String,
    pub pages: Vec<ControlPage>,
}

#[derive(Clone, Debug)]
pub struct TrackControls {
    pub track: TrackId,
    pub devices: Vec<ControlDevice>,
    pub xy: Option<(String, [ControlKnob; 2])>,
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) stamp: Option<Stamp>,
    pub(crate) tracks: Vec<TrackControls>,
}

impl Catalog {
    pub(crate) fn on_track(&self, track: Option<TrackId>) -> Option<&TrackControls> {
        self.tracks
            .iter()
            .find(|controls| Some(controls.track) == track)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Cursor {
    pub(crate) device: usize,
    pub(crate) page: usize,
}

impl Cursor {
    fn page(self, controls: &TrackControls) -> Option<&ControlPage> {
        controls.devices.get(self.device)?.pages.get(self.page)
    }

    fn valid(self, controls: &TrackControls) -> Self {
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
        if value.page(controls).is_some() {
            value
        } else {
            current
        }
    }

    fn wire_index(self, controls: &TrackControls, paged: bool) -> usize {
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

    pub(crate) fn macros(self, tracks: &Catalog, track: Option<TrackId>, paged: bool) -> Value {
        let Some(controls) = tracks.on_track(track) else {
            return json!({"t":"mac","id":track.map_or(json!(0), |id| json!(id)),"di":0,"devs":[],"pg":0,"pgs":[],"k":[]});
        };
        let current = self.valid(controls);
        let page = current.page(controls);
        let knobs: Vec<_> = page.map_or_else(Vec::new, |page| (0..8).map(|i| {
            let Some(knob) = page.knobs.get(i) else { return json!({"map":null}) };
            json!({"n":knob.name,"v":rounded(knob.normalized),"txt":knob.text,"a":knob.automated,"map":null})
        }).collect());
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

    pub(crate) fn display(
        self,
        tracks: &Catalog,
        track: Option<TrackId>,
        generation: u64,
    ) -> MacroFrame {
        let controls = tracks.on_track(track);
        let current = controls.map_or(Self::default(), |controls| self.valid(controls));
        let page = controls.and_then(|controls| {
            let device = controls.devices.get(current.device)?;
            Some((device.name.as_str(), device.pages.get(current.page)?))
        });
        MacroFrame::new(track, generation, current, page)
    }

    pub(crate) fn knob(
        self,
        controls: &TrackControls,
        index: u8,
        expected: (Option<usize>, Option<usize>),
        paged: bool,
    ) -> Option<&ControlKnob> {
        let cursor = self.valid(controls);
        if expected
            .0
            .is_some_and(|device| device != cursor.wire_index(controls, paged))
            || (paged && expected.1.is_some_and(|page| page != cursor.page))
        {
            return None;
        }
        cursor.page(controls)?.knobs.get(usize::from(index))
    }
}

pub(crate) fn xy(tracks: &Catalog, track: Option<TrackId>) -> Value {
    let pair = tracks.on_track(track).and_then(|track| track.xy.as_ref());
    let axis = |index: usize| {
        let Some((device, knobs)) = pair else {
            return json!({"map":null,"tilt":null});
        };
        let knob = &knobs[index];
        json!({"n":knob.name,"d":device,"v":rounded(knob.normalized),"txt":knob.text,"map":null,"tilt":null})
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

pub(crate) struct Gesture {
    stamp: Stamp,
    track: TrackId,
    kind: GestureKind,
    bindings: [Option<ControlBinding>; 2],
}

impl Gesture {
    pub(crate) fn new(
        stamp: Stamp,
        track: TrackId,
        kind: GestureKind,
        bindings: [Option<ControlBinding>; 2],
    ) -> Self {
        Self {
            stamp,
            track,
            kind,
            bindings,
        }
    }

    pub(crate) fn finish(
        self,
        session: &mut ProjectSession,
        track: TrackId,
        kind: GestureKind,
        bindings: &[Option<ControlBinding>; 2],
        values: [f64; 2],
    ) {
        if self.stamp == session.stamp()
            && self.track == track
            && self.kind == kind
            && &self.bindings == bindings
        {
            let changes: Vec<_> = self
                .bindings
                .into_iter()
                .zip(values)
                .filter_map(|(binding, value)| Some(binding?.command(value)))
                .collect();
            let _ = session.apply(self.stamp, &changes);
        }
    }
}
