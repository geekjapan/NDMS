// SPDX-License-Identifier: AGPL-3.0-only
// Watch keys and change threshold follow Nota DAW Team and contributors (2026).

use super::*;
use ndms_engine::MixerAutomation;
use ndms_racks::{RackKind, RackReadBudget};
use ndms_session::{AutomationLaneKey, DeviceId, DeviceKind, TrackId};
use std::collections::HashMap;

const VALUE_DELTA: f32 = 1e-6;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key {
    track: TrackId,
    kind: Kind,
    param: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Macro(i32),
    Param(usize),
}

impl Key {
    fn from_listener(spec: &ListenerSpec) -> Option<Self> {
        let track = serde_json::from_value(spec.filter.get("track")?.clone()).ok()?;
        let param = usize::try_from(spec.filter.get("param")?.as_u64()?).ok()?;
        let device = spec
            .filter
            .get("device")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
            .unwrap_or(-1);
        let kind = match spec.event.as_str() {
            "macro" if param < 8 => Kind::Macro(device),
            "param" => Kind::Param(usize::try_from(device).ok()?),
            _ => return None,
        };
        Some(Self { track, kind, param })
    }

    pub(super) fn event(self) -> &'static str {
        match self.kind {
            Kind::Macro(_) => "macro",
            Kind::Param(_) => "param",
        }
    }

    pub(super) fn payload(self, value: f32) -> Value {
        let device = match self.kind {
            Kind::Macro(device) => i64::from(device),
            Kind::Param(slot) => slot as i64,
        };
        json!({"track":self.track, "device":device, "param":self.param, "value":f64::from(value)})
    }
}

pub(super) struct Watches {
    entries: Vec<Watch>,
    stamp: Option<Stamp>,
}

struct Watch {
    key: Key,
    slots: Vec<usize>,
    track_index: Option<usize>,
    source: Option<Source>,
    modulated: bool,
    baseline: Option<(DeviceId, f32)>,
}

struct Source {
    device: DeviceId,
    base: f32,
    automation: Option<MixerAutomation>,
}

impl Watches {
    pub(super) fn new(session: &ProjectSession, specs: &[ListenerSpec]) -> Self {
        let mut watches = Self {
            entries: Vec::new(),
            stamp: None,
        };
        for (slot, spec) in specs.iter().enumerate() {
            let Some(key) = Key::from_listener(spec) else {
                continue;
            };
            if let Some(watch) = watches.entries.iter_mut().find(|watch| watch.key == key) {
                watch.slots.push(slot);
            } else {
                watches.entries.push(Watch {
                    key,
                    slots: vec![slot],
                    track_index: None,
                    source: None,
                    modulated: false,
                    baseline: None,
                });
            }
        }
        watches.observe(session, None, None, |_, _| {});
        watches
    }

    pub(super) fn disable(&mut self, slot: usize) {
        self.entries.retain_mut(|watch| {
            watch.slots.retain(|index| *index != slot);
            !watch.slots.is_empty()
        });
    }

    pub(super) fn reset_modulation(&mut self, mut discard: impl FnMut(Key, &[usize])) {
        for watch in &mut self.entries {
            if watch.modulated {
                discard(watch.key, &watch.slots);
                watch.baseline = None;
                watch.modulated = false;
            }
        }
    }

    pub(super) fn observe(
        &mut self,
        session: &ProjectSession,
        beat: Option<f64>,
        cv: Option<CvReadback<'_>>,
        mut changed: impl FnMut(Key, Option<f32>),
    ) {
        let stamp = session.stamp();
        let refresh = self.stamp.replace(stamp) != Some(stamp);
        let mut samples = Samples::default();
        for watch in &mut self.entries {
            if refresh {
                watch.source = samples.read(session, watch);
            }
            let next = watch.source.as_ref().map(|source| {
                let live = cv.and_then(|cv| cv.parameter(session, source.device, watch.key.param));
                watch.modulated = live.is_some();
                if let Some(value) = live {
                    return (source.device, value);
                }
                let value = match (&source.automation, beat) {
                    (Some(curve), Some(beat)) => {
                        let value = curve.value_at(beat);
                        match watch.key.kind {
                            Kind::Macro(_) => value.clamp(0., 1.),
                            Kind::Param(_) => value,
                        }
                    }
                    _ => source.base,
                };
                (source.device, value)
            });
            match (watch.baseline, next) {
                (Some((old, last)), Some((device, value))) if old == device => {
                    if (value - last).abs() >= VALUE_DELTA {
                        watch.baseline = next;
                        changed(watch.key, Some(value));
                    }
                }
                (old, _) => {
                    watch.baseline = next;
                    if old.is_some() {
                        changed(watch.key, None);
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct Samples {
    tracks: HashMap<TrackId, Option<usize>>,
    macros: HashMap<usize, Option<[f32; 8]>>,
    rack_budget: RackReadBudget,
}

impl Samples {
    fn read(&mut self, session: &ProjectSession, watch: &mut Watch) -> Option<Source> {
        let Key { track, kind, param } = watch.key;
        watch.track_index = *self.tracks.entry(track).or_insert_with(|| {
            watch
                .track_index
                .filter(|&index| session.track_id(index) == Some(track))
                .or_else(|| session.track_index(track))
        });
        let index = watch.track_index?;
        let document = session.document();
        let row = document.manifest().get("tracks")?.get(index)?;
        let (device, value) = match kind {
            Kind::Macro(_) => {
                let device = session.device_id_at_track_index(index, DeviceKind::Instrument, 0)?;
                let macros = self
                    .macros
                    .entry(index)
                    .or_insert_with(|| read_macros(document, row, &mut self.rack_budget))
                    .as_ref()?;
                (device, *macros.get(param)?)
            }
            Kind::Param(slot) => {
                let device = session.device_id_at_track_index(index, DeviceKind::Audio, slot)?;
                let node = row.get("devices")?.get(slot)?;
                let values = DeviceKind::Audio.builtin_parameter_values(document, node)?;
                (device, *values.get(param)? as f32)
            }
        };
        value.is_finite().then(|| Source {
            device,
            base: value,
            automation: watch.key.automation(session, row),
        })
    }
}

impl Key {
    fn automation(self, session: &ProjectSession, row: &Value) -> Option<MixerAutomation> {
        let lanes = row["automation"].as_array()?;
        let (index, lane) = lanes.iter().enumerate().rev().find(|(_, lane)| {
            if lane["suppressRead"] == true || lane["points"].as_array().is_none_or(Vec::is_empty) {
                return false;
            }
            match self.kind {
                Kind::Macro(_) => {
                    lane["target"] == 3
                        && lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
                        && lane["chain"].as_u64().is_none()
                        && lane["slot"].as_i64().unwrap_or(-1) == -1
                        && lane["pluginParamId"]
                            .as_str()
                            .and_then(|id| id.strip_prefix("macro")?.parse::<usize>().ok())
                            == Some(self.param + 1)
                }
                Kind::Param(slot) => {
                    AutomationLaneKey::from_lane(lane)
                        == Some(AutomationLaneKey(2, slot as i64, self.param as i64))
                }
            }
        })?;
        if session
            .overridden_automation(Some(self.track))
            .any(|i| i == index)
        {
            return None;
        }
        MixerAutomation::new(serde_json::from_value(lane["points"].clone()).ok()?).ok()
    }
}

fn read_macros(
    document: &ProjectDocument,
    row: &Value,
    budget: &mut RackReadBudget,
) -> Option<[f32; 8]> {
    let instrument = row.get("instrument")?;
    if row["type"] != 1 || !matches!(instrument["pluginId"].as_str(), None | Some("")) {
        return None;
    }
    let kind = match instrument["kind"].as_i64()? {
        3 => RackKind::Instrument,
        4 => RackKind::Drum,
        _ => return None,
    };
    let state = match &instrument["state"] {
        Value::Null => None,
        value => Some(value.as_str()?),
    };
    Some(budget.read(document, kind, state).ok()?.macro_values)
}
