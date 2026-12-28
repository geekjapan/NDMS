// SPDX-License-Identifier: AGPL-3.0-only
// Mixer and pickup behavior adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::sync::Arc;

use ndms_session::{AutomationTarget, ProjectSession, TrackId};

use super::{Catalog, Encoder, LAUNCHKEY_ID, MIXER_ID, Mode, Profile, ProfileAction, Role};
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

    pub fn launchkey_mode(&self, source: &str, destination: &str) -> bool {
        let source = source.to_ascii_lowercase();
        let destination = destination.to_ascii_lowercase();
        let daw_port = |name: &str| {
            name.strip_suffix(" in")
                .or_else(|| name.strip_suffix(" out"))
                .unwrap_or(name)
                .ends_with(" daw")
        };
        self.active.as_ref().is_some_and(|profile| {
            !profile.user
                && profile.id == LAUNCHKEY_ID
                && profile.matches(&source)
                && profile.matches(&destination)
                && daw_port(&source)
                && daw_port(&destination)
                && (source == destination
                    || source.strip_suffix(" out") == destination.strip_suffix(" in")
                        && source.ends_with(" out"))
        })
    }

    pub fn action(&self, signal: Signal, was_pressed: bool) -> Option<ProfileAction> {
        let decl = self.active.as_ref()?.controls.get(&signal.control)?;
        let Role::Action(action) = decl.role else {
            return None;
        };
        let steps = decl.encoder.steps(signal.feedback_value());
        match (action, steps) {
            (ProfileAction::Jog(_), Some(steps)) if steps != 0 => Some(ProfileAction::Jog(steps)),
            (ProfileAction::Track(direction), Some(steps)) if steps != 0 => {
                Some(ProfileAction::Track(direction * steps.signum() as i8))
            }
            (_, None) if signal.pressed() && !was_pressed => Some(action),
            _ => None,
        }
    }

    pub fn follow_track(&mut self, index: usize) {
        let bank = self.bank.clamp(index.saturating_sub(7), index);
        if bank != self.bank {
            self.bank = bank;
            self.reset_pickup();
        }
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
                let held = match parameter {
                    Parameter::Gain => edits
                        .latched_value(AutomationTarget::Volume { track })
                        .map(|value| value / 1.5),
                    Parameter::Pan => edits
                        .latched_value(AutomationTarget::Pan { track })
                        .map(|value| (value + 1.0) / 2.0),
                    _ => None,
                };
                edits
                    .tracks
                    .entry((track, parameter))
                    .or_insert((current, held.unwrap_or(current)))
            }
            Target::Master => {
                let held = edits
                    .latched_value(AutomationTarget::MasterVolume)
                    .map(|value| value / 1.5);
                edits.master.get_or_insert_with(|| {
                    let current = session.document().manifest()["transport"]["masterVolume"]
                        .as_f64()
                        .unwrap_or(1.0)
                        / 1.5;
                    (current, held.unwrap_or(current))
                })
            }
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

#[cfg(test)]
mod tests {
    use eframe::egui::Context;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    use super::*;
    use crate::{Action, Desktop, Workspace, midi_monitor::mapping::Kind};

    #[test]
    fn f1022_relative_steps_follow_the_latched_value_and_absolute_return_is_written() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},
                "tracks":[{"type":0,"volume":0.0}]
            }))
            .unwrap();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;

        let encoder = Control {
            kind: Kind::Cc,
            channel: 0,
            number: 1,
        };
        let fader = Control {
            number: 2,
            ..encoder
        };
        let mut runtime = Runtime {
            active: Some(Arc::new(Profile {
                id: "record-test".into(),
                name: "Record test".into(),
                source: "synthetic".into(),
                user: false,
                pickup: false,
                patterns: vec![],
                controls: BTreeMap::from([
                    (
                        encoder,
                        super::super::Declaration {
                            role: Role::Knob(0),
                            encoder: Encoder::Twos,
                        },
                    ),
                    (
                        fader,
                        super::super::Declaration {
                            role: Role::Fader(0),
                            encoder: Encoder::Absolute,
                        },
                    ),
                ]),
            })),
            mode: Mode::Volume,
            ..Default::default()
        };
        for (beat, control, data) in [(2.0, encoder, 32), (4.0, encoder, 16), (6.0, fader, 0)] {
            app.playback.beat = beat;
            app.publish_parameter_latches(&ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            let mut edits = Edits::default();
            edits.read_latches(&ctx, Some(session));
            let signal =
                Signal::decode(ndms_io::MidiEvent::new(1, &[control.word(data)]).unwrap()).unwrap();
            runtime.apply(signal, session, false, &mut edits, |_, _| false);
            let commands = edits.commands_for(Some(session));
            assert_eq!(commands.len(), 1, "beat {beat}");
            app.dispatch(Action::ControllerCommands(commands), &ctx);
        }
        app.playback.beat = 8.0;
        app.dispatch(Action::Stop, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let points = session.document().manifest()["tracks"][0]["automation"][0]["points"]
            .as_array()
            .unwrap();
        assert_eq!(
            points
                .iter()
                .map(|point| (
                    point["beat"].as_f64().unwrap(),
                    point["value"].as_f64().unwrap()
                ))
                .collect::<Vec<_>>(),
            [
                (2.0, 0.0),
                (2.0, 0.375),
                (4.0, 0.5625),
                (6.0, 0.0),
                (8.0, 0.0)
            ]
        );
    }
}
