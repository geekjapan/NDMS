// SPDX-License-Identifier: AGPL-3.0-only
// Mixer and pickup behavior adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::sync::Arc;

use ndms_session::{ProjectSession, TrackId};

use super::{Catalog, Encoder, MIXER_ID, Mode, Profile, Role};
use crate::midi_monitor::mapping::{Control, Edits, Parameter, Signal, current, tracks};

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Track(TrackId, Parameter),
    Master,
}

#[derive(Default)]
struct Pickup {
    target: Option<Target>,
    previous: Option<f64>,
    written: Option<f64>,
}

impl Pickup {
    fn accepts(&mut self, target: Target, value: f64, current: f64) -> bool {
        if self.target != Some(target) {
            *self = Self {
                target: Some(target),
                ..Self::default()
            };
        }
        let caught = self
            .written
            .is_some_and(|written| (written - current).abs() <= 1e-3);
        let crossed = self
            .previous
            .is_some_and(|previous| (previous - current) * (value - current) <= 0.0);
        self.previous = Some(value);
        let accept = caught || crossed || (value - current).abs() <= 2.0 / 127.0;
        self.written = accept.then_some(value);
        accept
    }
}

#[derive(Default)]
pub(in crate::midi_monitor) struct Runtime {
    pub choice: Option<String>,
    pub active: Option<Arc<Profile>>,
    pub pickup_choice: Option<bool>,
    bank: usize,
    mode: Mode,
    pickup: BTreeMap<Control, Pickup>,
}

impl Runtime {
    pub fn rematch(&mut self, catalog: &Catalog, name: &str) -> bool {
        let matched = match self.choice.as_deref() {
            None => catalog.matched(name),
            Some(id) => catalog.explicit(id),
        };
        match (&self.active, matched) {
            (None, None) => return false,
            (Some(active), Some(matched)) if Arc::ptr_eq(active, matched) => return false,
            _ => {}
        }
        self.active = matched.cloned();
        self.reset();
        true
    }

    pub fn reset(&mut self) {
        self.bank = 0;
        self.mode = Mode::Device;
        self.pickup.clear();
    }

    pub fn reset_pickup(&mut self) {
        self.pickup.clear();
    }

    pub fn pickup_enabled(&self) -> bool {
        self.pickup_choice != Some(false)
            && self.active.as_ref().is_some_and(|profile| profile.pickup)
    }

    pub fn auto_mixer(&self, legacy: bool) -> bool {
        self.active.is_none()
            && match self.choice.as_deref() {
                None => legacy,
                Some(MIXER_ID) => true,
                Some(_) => false,
            }
    }

    pub fn bank_origin(&self, session: &ProjectSession) -> usize {
        self.bank.min(tracks(session).len().saturating_sub(1))
    }

    pub fn mode_label(&self, auto_mixer: bool) -> &'static str {
        match self.mode {
            Mode::Device if auto_mixer => "Volume",
            Mode::Device => "Device",
            Mode::Volume => "Volume",
            Mode::Pan => "Pan",
        }
    }

    pub fn show_knob_mode(&mut self, ui: &mut eframe::egui::Ui) {
        if !self.active.as_ref().is_some_and(|profile| {
            profile
                .controls
                .values()
                .any(|decl| matches!(decl.role, Role::Knob(_)))
        }) {
            return;
        }
        eframe::egui::ComboBox::from_id_salt("controller-profile-knob-mode")
            .selected_text(self.mode_label(false))
            .show_ui(ui, |ui| {
                for (mode, label) in [
                    (Mode::Device, "Device"),
                    (Mode::Volume, "Volume"),
                    (Mode::Pan, "Pan"),
                ] {
                    if ui.selectable_label(mode == self.mode, label).clicked() {
                        self.set_mode(mode);
                    }
                }
            })
            .response
            .on_hover_text("Select Volume or Pan to map knobs to the mixer.");
    }

    fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            self.reset_pickup();
        }
    }

    pub fn apply(
        &mut self,
        signal: Signal,
        session: &ProjectSession,
        was_pressed: bool,
        edits: &mut Edits,
        target_is_learned: impl Fn(TrackId, Parameter) -> bool,
    ) {
        let Some(decl) = self
            .active
            .as_ref()
            .and_then(|profile| profile.controls.get(&signal.control))
            .copied()
        else {
            return;
        };
        let steps = decl.encoder.steps(signal.feedback_value());
        if steps == Some(0) {
            return;
        }
        let pressed = steps.is_some() || (signal.pressed() && !was_pressed);
        let bank = self.bank_origin(session);
        self.bank = bank;
        let target = match decl.role {
            Role::Bank(step) if pressed => {
                let limit = tracks(session).len().saturating_sub(8);
                let next = bank.saturating_add_signed(step).min(limit);
                let next = if step > 0 { bank.max(next) } else { next };
                if bank != next {
                    self.bank = next;
                    self.reset_pickup();
                }
                return;
            }
            Role::Mode(mode) if pressed => {
                self.set_mode(mode);
                return;
            }
            Role::MasterFader => Target::Master,
            Role::Fader(index) => {
                let Some(track) = session.track_id(bank + index) else {
                    return;
                };
                Target::Track(track, Parameter::Gain)
            }
            Role::Knob(index) => {
                let parameter = match self.mode {
                    Mode::Volume => Parameter::Gain,
                    Mode::Pan => Parameter::Pan,
                    _ => return,
                };
                let Some(track) = session.track_id(bank + index) else {
                    return;
                };
                Target::Track(track, parameter)
            }
            _ => return,
        };
        let position = match target {
            Target::Track(track, parameter) => {
                if target_is_learned(track, parameter) {
                    return;
                }
                let Some(current) = current(session, track, parameter) else {
                    return;
                };
                edits
                    .tracks
                    .entry((track, parameter))
                    .or_insert((current, current))
            }
            Target::Master => edits.master.get_or_insert_with(|| {
                let current = session.document().manifest()["transport"]["masterVolume"]
                    .as_f64()
                    .unwrap_or(1.0)
                    / 1.5;
                (current, current)
            }),
        };
        if let Some(steps) = steps {
            position.1 = (position.1 + f64::from(steps) / 128.0).clamp(0.0, 1.0);
        } else if !self.pickup_enabled()
            || self.pickup.entry(signal.control).or_default().accepts(
                target,
                signal.value,
                position.1.clamp(0.0, 1.0),
            )
        {
            position.1 = signal.value;
        }
    }
}

impl Encoder {
    fn steps(self, value: u8) -> Option<i16> {
        let value = i16::from(value);
        Some(match self {
            Self::Absolute => return None,
            Self::Twos if value < 64 => value,
            Self::Twos => value - 128,
            Self::SignBit if value < 64 => value,
            Self::SignBit => -(value & 0x3f),
            Self::Offset => value - 64,
            Self::OffsetDirection => (value - 64).signum(),
        })
    }
}
