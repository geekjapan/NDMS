// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::ops::RangeInclusive;

use eframe::egui::{self, Ui};
use ndms_engine::{RackAddress, RackControl};
use ndms_racks::{Chain, HostedEffectAddress, RackKind, RackState};
use ndms_session::{
    AutomationLaneKey, AutomationTarget, Command, ControllerTarget, DeviceId, DeviceKind,
    ProjectSession, RackEdit, Stamp, TrackId,
};

use crate::browser::device_drop::{self, RackPlacement, RackTarget};
use crate::control_automation::Control;
use crate::mixer::{self, Scale};
use crate::settings::plugin_visibility::{Format, Visibility};
use crate::{control_automation, theme};

use super::super::factory_kits::KitDrop;
use super::super::{
    Audition, Card, available_devices, device_name,
    parameters::rack_child::RackChild as AutomationRackChild, rack_kind, sidechain,
};
use super::{ChainDetails, RackChild, RackPlace};

mod custom;
pub(super) mod drum;
mod macros;
mod rows;
mod zones;
use macros::Macros;

pub(super) const CHILD_LIMIT: usize = 1024;
const CHAIN_LIMIT: usize = 128;
const MIDI_CHAIN_LIMIT: usize = 16;

pub(super) struct ConfirmRackEdit {
    stamp: Stamp,
    track: TrackId,
    subject: String,
    verb: &'static str,
    commands: Vec<Command>,
}

impl ConfirmRackEdit {
    pub(super) fn remove(
        stamp: Stamp,
        track: TrackId,
        subject: String,
        commands: Vec<Command>,
    ) -> Self {
        Self {
            stamp,
            track,
            subject,
            verb: "Remove",
            commands,
        }
    }

    pub(super) fn show(
        self,
        context: &egui::Context,
        stamp: Stamp,
        track: TrackId,
        commands: &mut Vec<Command>,
    ) -> Option<Self> {
        if self.stamp != stamp || self.track != track {
            return None;
        }
        let dialog = egui::Modal::new(egui::Id::new("confirm-rack-edit")).show(context, |ui| {
            ui.set_max_width(360.0);
            ui.heading(format!("{} {}?", self.verb, self.subject));
            ui.label(loc(
                "Linked settings may be removed. You can undo this edit.",
            ));
            ui.horizontal(|ui| {
                let cancel = ui.button(loc("Cancel")).clicked();
                let confirm = ui
                    .button(format!("Confirm {}", self.verb.to_lowercase()))
                    .clicked();
                (confirm, cancel)
            })
            .inner
        });
        let (confirm, cancel) = dialog.inner;
        if confirm {
            commands.extend(self.commands);
        } else if !cancel && !dialog.should_close() {
            return Some(self);
        }
        None
    }
}

pub(super) struct RackEditor<'a> {
    rack: DeviceId,
    session: &'a ProjectSession,
    address: RackAddress,
    outer_chain: Option<usize>,
    pub(super) mapping: Option<usize>,
    pub(super) place: Option<RackPlace>,
    /// A Drum Rack and a rack inside a rack take no selection.
    pub(super) selectable: bool,
    meters: Option<&'a crate::playback::DeviceMeters>,
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(super) hosted: Option<&'a mut super::super::plugins::PluginInspector>,
    plugins: &'a [ndms_plugins::PluginDescriptor],
    plugin_visibility: &'a Visibility,
    stamp: Stamp,
    track: TrackId,
    commands: &'a mut Vec<Command>,
    confirmation: &'a mut Option<ConfirmRackEdit>,
    custom_action: &'a mut Option<crate::custom_devices::Action>,
}

impl<'a> RackEditor<'a> {
    /// The Controller menu of a control on the rack itself. A nested rack has none
    /// (RackCard.RightPanel.cs 142, RackCardView.Drum.cs 630).
    fn controller_menu(
        &self,
        response: &egui::Response,
        target: impl FnOnce(DeviceId) -> ControllerTarget,
    ) {
        if self.outer_chain.is_none() {
            crate::midi_monitor::target_menu(response, target(self.rack));
        }
    }

    fn switch_menu(&self, response: &egui::Response, chain: usize, solo: bool) {
        self.controller_menu(response, |rack| {
            if solo {
                ControllerTarget::ChainSolo(rack, chain)
            } else {
                ControllerTarget::ChainMute(rack, chain)
            }
        });
    }

    pub(super) fn show_hosted(
        &mut self,
        ui: &mut Ui,
        chain: usize,
        slot: Option<usize>,
        plugin: ndms_plugins::PluginId,
        bypassed: bool,
    ) {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if let Some(hosted) = self.hosted.as_deref_mut() {
            let key_slot = slot.filter(|_| {
                hosted
                    .sidechain_name(self.stamp.generation, plugin)
                    .is_some()
            });
            hosted.show_rack_effect(
                ui,
                self.session,
                super::super::RackHostedRequest {
                    stamp: self.stamp,
                    track: self.track,
                    rack: self.rack,
                    rack_slot: match self.address {
                        RackAddress::Audio(slot) => Some(slot),
                        _ => None,
                    },
                    address: ndms_session::RackHostedAddress {
                        drum: self.outer_chain,
                        chain,
                        slot,
                    },
                    plugin,
                    enabled: false,
                },
                bypassed,
            );
            if let Some(slot) = key_slot {
                self.sidechain(ui, chain, slot, (-1, true));
            }
        }
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        let _ = (ui, chain, slot, plugin, bypassed);
    }

    /// The name and parameters of an approved plug-in with a loaded worker.
    fn hosted_parameters(
        &self,
        chain: usize,
        slot: Option<usize>,
        plugin: ndms_plugins::PluginId,
    ) -> Option<(String, &[ndms_plugins::ParameterInfo])> {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        {
            let hosted = self.hosted.as_deref()?;
            let address = ndms_session::RackHostedAddress {
                drum: self.outer_chain,
                chain,
                slot,
            };
            let device = self.session.rack_hosted_id(self.rack, address)?;
            let name = hosted
                .plugin_name(plugin)
                .map_or_else(|| plugin.to_string(), str::to_owned);
            Some((name, hosted.rack_parameters(device)?))
        }
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        {
            let _ = (chain, slot, plugin);
            None
        }
    }

    pub(super) fn device(&self) -> DeviceId {
        self.rack
    }

    pub(super) fn session(&self) -> &'a ProjectSession {
        self.session
    }

    /// Names one of this rack's children for the controls drawn inside its scope.
    pub(super) fn child(
        &self,
        chain: usize,
        address: super::ChildAddress,
        value: std::sync::Arc<serde_json::Value>,
    ) -> AutomationRackChild {
        AutomationRackChild {
            track: self.track,
            rack: self.rack,
            host: self.host_index(),
            chain,
            stage: address.kind,
            slot: address.slot,
            value,
        }
    }

    pub(super) fn select(&mut self, place: RackPlace) {
        if self.selectable {
            self.place = Some(place);
        }
    }

    pub(super) fn is_selected(&self, chain: usize, stage: DeviceKind, slot: usize) -> bool {
        self.place == Some(RackPlace::Device { chain, stage, slot })
    }
    pub(super) fn audition(&self, chain: usize, kind: DeviceKind, slot: usize) -> Audition {
        let held = match kind {
            DeviceKind::Audio => Audition::rack_child(
                self.session,
                self.track,
                self.rack,
                HostedEffectAddress {
                    drum: self.outer_chain,
                    chain,
                    slot,
                },
            ),
            DeviceKind::Instrument => self.held(RackControl::Instrument(chain)),
            DeviceKind::Midi => self.held(RackControl::Midi { chain, slot }),
        };
        if self.outer_chain.is_some() {
            return held;
        }
        held.on_child(RackChild {
            rack: self.rack,
            chain,
            stage: kind,
            slot,
        })
    }

    /// Where a held rack control is heard before its edit is saved.
    fn held(&self, control: RackControl) -> Audition {
        let audition = Audition::rack_control(self.session, self.track, self.address, control);
        // Nota records no gesture of a rack inside a rack (MacroPanel.cs:160).
        if control == RackControl::Macro && self.outer_chain.is_none() {
            audition.with_macro_lanes(self.rack)
        } else {
            audition
        }
    }

    /// The marker and menu of a macro's lane. Nota binds no macro of a rack inside a rack
    /// (MacroPanel.cs:168).
    fn macro_lane(&self, ui: &Ui, response: &egui::Response, index: usize, default: f64) {
        let (stage, slot) = match self.address {
            _ if self.outer_chain.is_some() => return,
            RackAddress::Instrument => (2, -1),
            RackAddress::Audio(slot) => (2, slot as i64),
            RackAddress::Midi(slot) => (4, slot as i64),
            RackAddress::Drum(_) => return,
        };
        let track = (self.track != TrackId::MASTER).then_some(self.track);
        let control = Control {
            session: self.session,
            track,
            key: AutomationLaneKey(stage, slot, index as i64),
            target: match (track, self.address) {
                (None, RackAddress::Audio(slot)) => AutomationTarget::MasterDevice {
                    index: slot,
                    param: index,
                },
                _ => AutomationTarget::Device {
                    device: self.rack,
                    param: index,
                },
            },
            reset: self.command(RackEdit::SetMacro {
                index,
                value: Some(default),
                name: None,
            }),
        };
        if stage == 4 {
            control.show(ui, response);
        } else {
            control.named(ui, response, ndms_racks::MACRO_IDS[index]);
        }
    }

    pub(super) fn clipboard_context(
        &mut self,
    ) -> (&ProjectSession, Option<usize>, &mut Vec<Command>) {
        (self.session, self.outer_chain, self.commands)
    }

    pub(super) fn browser_drop(
        &self,
        ui: &Ui,
        rect: egui::Rect,
        kind: RackKind,
        placement: RackPlacement,
    ) {
        device_drop::drop_on(
            ui,
            rect,
            self.session,
            device_drop::Target::Rack {
                track: self.track,
                rack: RackTarget {
                    device: self.rack,
                    outer_chain: self.outer_chain,
                    kind,
                    placement,
                },
            },
            None,
            None,
        );
        if self.outer_chain.is_none()
            && kind != RackKind::Drum
            && let Some(drop) = KitDrop::take(ui, rect, self.stamp, Some(self.track))
        {
            let chain = match placement {
                RackPlacement::Chain(chain) => Some(chain),
                RackPlacement::NewChain { .. } => None,
            };
            drop.load_chain(ui.ctx(), kind, self.track, self.rack, chain);
        } else {
            KitDrop::swallow(ui, rect);
        }
    }

    pub(super) fn new(
        card: Card<'_>,
        session: &'a ProjectSession,
        track: TrackId,
        commands: &'a mut Vec<Command>,
        confirmation: &'a mut Option<ConfirmRackEdit>,
        custom_action: &'a mut Option<crate::custom_devices::Action>,
        surface: &super::RackSurface<'a>,
    ) -> Self {
        Self {
            rack: card.id,
            session,
            address: match card.stage {
                DeviceKind::Instrument => RackAddress::Instrument,
                DeviceKind::Audio => RackAddress::Audio(card.slot),
                DeviceKind::Midi => RackAddress::Midi(card.slot),
            },
            outer_chain: None,
            mapping: None,
            place: None,
            selectable: rack_kind(card) != Some(RackKind::Drum),
            meters: surface.meters,
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            hosted: None,
            plugins: surface.plugins,
            plugin_visibility: surface.plugin_visibility,
            stamp: session.stamp(),
            track,
            commands,
            confirmation,
            custom_action,
        }
    }

    pub(super) fn nested(&mut self, outer_chain: usize) -> RackEditor<'_> {
        RackEditor {
            rack: self.rack,
            session: self.session,
            address: RackAddress::Drum(outer_chain),
            outer_chain: Some(outer_chain),
            mapping: None,
            place: None,
            selectable: false,
            meters: self.meters,
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            hosted: self.hosted.as_deref_mut(),
            plugins: self.plugins,
            plugin_visibility: self.plugin_visibility,
            stamp: self.stamp,
            track: self.track,
            commands: self.commands,
            confirmation: self.confirmation,
            custom_action: self.custom_action,
        }
    }

    pub(super) fn readback(&self, ui: &Ui) -> Option<&'a ndms_racks::RackReadback> {
        let data = self.meters?.rack(self.session, self.track, self.address)?;
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
        Some(data)
    }

    fn host_index(&self) -> i32 {
        match self.address {
            RackAddress::Instrument => -1,
            RackAddress::Audio(slot) => slot as i32,
            RackAddress::Midi(slot) => ndms_racks::grouping::MIDI_BASE - slot as i32,
            RackAddress::Drum(outer) => ndms_racks::grouping::DRUM_BASE - outer as i32,
        }
    }

    pub(super) fn sidechain(
        &mut self,
        ui: &mut Ui,
        chain: usize,
        slot: usize,
        (kind, parts): (i32, bool),
    ) {
        let at = sidechain::Nested {
            host: self.host_index(),
            chain,
            slot,
            kind,
            parts,
        };
        let (title, empty) = match kind {
            26 => ("Carrier track", "None"),
            10 | 30 => ("MIDI source", "None"),
            _ => ("Sidechain source", "Internal"),
        };
        let label = ui.label(theme::secondary(loc(title)));
        let caption = (label.id, empty);
        if let Some(edit) = sidechain::nested(ui, self.session, self.track, at, caption) {
            let activate_vocoder_track = kind == 26
                && matches!(
                    &edit,
                    RackEdit::SetSidechain {
                        source: Some(_),
                        tap_pre: None,
                        ..
                    }
                );
            self.apply(edit);
            if activate_vocoder_track {
                // VocoderDeviceBody.cs:222-223: picking a carrier track switches Carrier to Track.
                self.apply(RackEdit::SetDeviceParameter {
                    chain,
                    kind: DeviceKind::Audio,
                    slot,
                    index: 8,
                    value: 1.0,
                });
            }
        }
    }

    fn command(&self, edit: RackEdit) -> Command {
        let rack = self.rack;
        if let Some(outer_chain) = self.outer_chain {
            return Command::EditNestedDrumRack {
                rack,
                outer_chain,
                edit,
            };
        }
        match edit {
            RackEdit::MoveChain { chain, index } => Command::MoveRackChain { rack, chain, index },
            RackEdit::DuplicateChain { chain, index } => {
                Command::DuplicateRackChain { rack, chain, index }
            }
            RackEdit::MoveChild {
                chain,
                kind,
                slot,
                index,
            } => Command::MoveRackChild {
                rack,
                chain,
                kind,
                slot,
                index,
            },
            RackEdit::DuplicateChild {
                chain,
                kind,
                slot,
                index,
            } => Command::DuplicateRackChild {
                rack,
                chain,
                kind,
                slot,
                index,
            },
            RackEdit::SetDeviceParameter {
                chain,
                kind,
                slot,
                index,
                value,
            } => Command::SetRackDeviceParameter {
                rack,
                chain,
                kind,
                slot,
                index,
                value,
            },
            _ => Command::EditRack { rack, edit },
        }
    }

    pub(super) fn apply_checked(&mut self, ui: &Ui, edit: RackEdit) -> bool {
        let command = self.command(edit);
        crate::devices_editor::clipboard::apply(
            ui,
            self.session,
            self.commands,
            vec![command],
            None,
        )
    }

    /// A press on a macro that a curve plays takes over from the curve, moved or not.
    pub(super) fn press_macro(&self, ui: &Ui, response: &egui::Response, index: usize) {
        let edit = self.command(RackEdit::SetMacro {
            index,
            value: Some(0.),
            name: None,
        });
        let target = self.held(RackControl::Macro).target;
        let target = target.map(|target| (target, index as u32));
        let held = control_automation::Press::Value(edit.into(), target);
        control_automation::press(ui, response, self.stamp, held);
    }

    pub(super) fn apply(&mut self, edit: RackEdit) {
        self.commands.push(self.command(edit));
    }

    pub(super) fn remove(&mut self, subject: String, edit: RackEdit) {
        self.confirm("Remove", subject, [edit]);
    }

    fn confirm(
        &mut self,
        verb: &'static str,
        subject: String,
        edits: impl IntoIterator<Item = RackEdit>,
    ) {
        *self.confirmation = Some(ConfirmRackEdit {
            stamp: self.stamp,
            track: self.track,
            subject,
            verb,
            commands: edits.into_iter().map(|edit| self.command(edit)).collect(),
        });
    }
}

pub(super) struct RackControls {
    pub(super) kind: RackKind,
    gain: f32,
    mode: i32,
    selector: f32,
    dry_wet: f32,
    pdc: bool,
    selector_follow: bool,
    mono: bool,
    glide: f32,
    merge: bool,
    thru: bool,
    swing: f32,
    humanize: f32,
    macros: Macros,
    status: Option<String>,
}

impl RackControls {
    pub(super) fn from_state(state: &RackState, chains: &[ChainDetails]) -> Self {
        Self {
            kind: state.kind,
            gain: state.volume,
            mode: state.mode,
            selector: state.selector,
            dry_wet: state.dry_wet,
            pdc: state.pdc,
            selector_follow: state.selector_follow,
            mono: state.mono,
            glide: state.glide,
            merge: state.merge,
            thru: state.thru,
            swing: state.swing,
            humanize: state.humanize,
            macros: Macros::from_state(state, chains),
            status: rows::effect_status(state),
        }
    }

    pub(super) fn show(&self, ui: &mut Ui, chains: &[ChainDetails], edit: &mut RackEditor<'_>) {
        if let Some(index) = edit.mapping {
            self.macros.map_mode(ui, index, self.selector, edit);
            return;
        }
        let key = ui.make_persistent_id(("rack-zones", edit.rack));
        let mut zones_open = ui.data(|data| data.get_temp::<bool>(key)).unwrap_or(false);
        let add = ui
            .horizontal_wrapped(|ui| {
                let add = ui
                    .add_enabled(
                        chains.len() < chain_limit(self.kind),
                        egui::Button::new(loc("Add chain")),
                    )
                    .on_disabled_hover_text(loc("Rack chain capacity reached."));
                if add.enabled() {
                    edit.browser_drop(
                        ui,
                        add.rect,
                        self.kind,
                        RackPlacement::NewChain { pad: None },
                    );
                }
                let add = add.clicked();
                let title = if self.kind == RackKind::Audio {
                    "Select ranges"
                } else {
                    "Zones"
                };
                if ui.selectable_label(zones_open, title).clicked() {
                    zones_open = !zones_open;
                    ui.data_mut(|data| data.insert_temp(key, zones_open));
                }
                add
            })
            .inner;
        if add {
            edit.apply(RackEdit::AddChain {
                instrument_kind: None,
            });
        }
        self.settings(ui, edit);
        if zones_open {
            self.show_zones(ui, chains, edit);
        }
        ui.collapsing(loc("Macros"), |ui| self.macros.show_slots(ui, edit, true));
    }

    fn settings(&self, ui: &mut Ui, edit: &mut RackEditor<'_>) {
        ui.collapsing(loc("Rack settings"), |ui| {
            if matches!(self.kind, RackKind::Audio | RackKind::Midi) {
                let modes = [(0, "Parallel"), (1, "Series"), (2, "Select")];
                let modes = modes
                    .into_iter()
                    .filter(|(mode, _)| self.kind != RackKind::Midi || *mode != 1);
                mode_picker(ui, self.mode, modes, edit);
            }
            if matches!(self.kind, RackKind::Audio | RackKind::Midi) {
                let held = edit.held(RackControl::Selector);
                scalar(
                    ui,
                    "Rack selector",
                    self.selector,
                    0.0..=1.0,
                    held,
                    |selector| {
                        edit.apply(RackEdit::SetSelector { selector });
                    },
                );
            }
            if self.kind != RackKind::Midi {
                let held = edit.held(RackControl::Volume);
                let gain = Scaled::gain("Rack gain", self.gain).show(ui, held, |volume| {
                    edit.apply(RackEdit::SetRackGain { volume });
                });
                edit.controller_menu(&gain, ControllerTarget::RackGain);
            }
            match self.kind {
                RackKind::Audio => {
                    check(ui, "Delay compensation", self.pdc, |enabled| {
                        edit.apply(RackEdit::SetRackPdc { enabled });
                    });
                    let held = edit.held(RackControl::DryWet);
                    scalar(ui, "Dry/Wet", self.dry_wet, 0.0..=1.0, held, |value| {
                        edit.apply(RackEdit::SetDryWet { value });
                    });
                    check(ui, "Follow selector", self.selector_follow, |follow| {
                        edit.apply(RackEdit::SetSelectorFollow { follow });
                    });
                }
                RackKind::Midi => {
                    check(ui, "Merge MIDI chains", self.merge, |merge| {
                        edit.apply(RackEdit::SetMidiOutput {
                            merge: Some(merge),
                            thru: None,
                        });
                    });
                    check(ui, "Pass input through", self.thru, |thru| {
                        edit.apply(RackEdit::SetMidiOutput {
                            merge: None,
                            thru: Some(thru),
                        });
                    });
                }
                RackKind::Instrument => {
                    check(ui, "Mono", self.mono, |mono| {
                        edit.apply(RackEdit::SetInstrumentBehavior {
                            mono: Some(mono),
                            glide: None,
                        });
                    });
                    let held = edit.held(RackControl::Glide);
                    scalar(ui, "Glide", self.glide, 0.0..=1.0, held, |glide| {
                        edit.apply(RackEdit::SetInstrumentBehavior {
                            mono: None,
                            glide: Some(glide),
                        });
                    });
                }
                RackKind::Drum => {}
            }
        });
    }
}

fn mode_picker(
    ui: &mut Ui,
    current: i32,
    choices: impl Iterator<Item = (u8, &'static str)> + Clone,
    edit: &mut RackEditor<'_>,
) {
    let selected = choices
        .clone()
        .find(|(mode, _)| i32::from(*mode) == current)
        .map_or("Unknown", |(_, label)| label);
    ui.horizontal_wrapped(|ui| {
        let label = ui.label("Rack mode");
        egui::ComboBox::from_id_salt("rack-mode")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (mode, title) in choices {
                    if ui
                        .selectable_label(i32::from(mode) == current, title)
                        .clicked()
                    {
                        edit.apply(RackEdit::SetRackMode { mode });
                    }
                }
            })
            .response
            .labelled_by(label.id);
    });
}

pub(super) fn chain_limit(kind: RackKind) -> usize {
    match kind {
        RackKind::Midi => MIDI_CHAIN_LIMIT,
        RackKind::Drum => drum::PAD_LIMIT,
        RackKind::Instrument | RackKind::Audio => CHAIN_LIMIT,
    }
}

pub(super) struct ChainControls {
    summary: String,
    name: String,
    gain: f32,
    pan: f32,
    mute: bool,
    solo: bool,
    trigger: i32,
    choke: i32,
    tune: i32,
    decay: f32,
    key: [i32; 2],
    velocity: [i32; 2],
    select: [i32; 2],
    transpose: i32,
    velocity_scale: f32,
    pub(super) instrument: i32,
    has_instrument: bool,
    audio_count: usize,
    midi_count: usize,
}

impl ChainControls {
    pub(super) fn from_state(rack: &RackState, chain: &Chain) -> Self {
        Self {
            summary: rows::summary(rack, chain),
            name: chain.name.clone(),
            gain: chain.gain,
            pan: chain.pan,
            mute: chain.mute,
            solo: chain.solo,
            trigger: chain.trigger,
            choke: chain.choke_group,
            tune: chain.tune,
            decay: chain.decay,
            key: chain.key,
            velocity: chain.velocity,
            select: chain.select,
            transpose: chain.transpose,
            velocity_scale: chain.velocity_scale,
            instrument: chain.instrument.kind,
            has_instrument: chain.instrument.kind >= 0 || !chain.instrument.plugin_id.is_empty(),
            audio_count: chain.effects.len(),
            midi_count: chain.midi.len(),
        }
    }

    /// The name the chain was given: empty while it goes by its number.
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        kind: RackKind,
        display: &str,
        chain: usize,
        chains: &[ChainDetails],
        edit: &mut RackEditor<'_>,
    ) {
        self.insertion(ui, kind, display, chain, edit);
        let row = chain_row_id(edit.device(), chain);
        let asked = ui.data(|data| data.get_temp(rename_key())) == Some(row);
        egui::CollapsingHeader::new(loc("Chain settings"))
            .open(asked.then_some(true))
            .show(ui, |ui| {
                self.mix(ui, kind, chain, edit);
                let rename = takes_rename(ui, row);
                if let Some(name) = edit_name(ui, "Chain name", &self.name, edit.stamp, rename) {
                    edit.apply(RackEdit::SetChainName { chain, name });
                }
                self.zones(ui, kind, chain, edit);
            });
        self.actions(ui, kind, display, chain, chains, edit);
    }

    fn insertion(
        &self,
        ui: &mut Ui,
        kind: RackKind,
        display: &str,
        chain: usize,
        edit: &mut RackEditor<'_>,
    ) {
        ui.vertical(|ui| {
            if matches!(kind, RackKind::Instrument | RackKind::Drum)
                && let Some(instrument_kind) = device_menu(
                    ui,
                    if self.has_instrument {
                        "Replace chain instrument"
                    } else {
                        "Add chain instrument"
                    },
                    DeviceKind::Instrument,
                    true,
                    |code| {
                        code != self.instrument
                            && !matches!(code, 1 | 3 | 20)
                            && (code != 4 || kind == RackKind::Instrument)
                    },
                    |_| {},
                )
            {
                let set = RackEdit::SetChainInstrument {
                    chain,
                    instrument_kind,
                };
                if self.has_instrument {
                    // A direct replacement preserves parameter numbers. Detach the old
                    // instrument first so its macro targets cannot drive the new one.
                    let clear = RackEdit::SetChainInstrument {
                        chain,
                        instrument_kind: -1,
                    };
                    edit.confirm(
                        "Replace",
                        format!("{display} instrument and clear its macro mappings"),
                        [clear, set],
                    );
                } else {
                    edit.apply(set);
                }
            }
            if self.has_instrument && ui.button(loc("Remove chain instrument")).clicked() {
                edit.remove(
                    format!("{display} instrument"),
                    RackEdit::SetChainInstrument {
                        chain,
                        instrument_kind: -1,
                    },
                );
            }
            if kind == RackKind::Midi || (kind == RackKind::Instrument && chain < 16) {
                add_effect(ui, edit, kind, chain, DeviceKind::Midi, self.midi_count);
            }
            if kind != RackKind::Midi {
                add_effect(ui, edit, kind, chain, DeviceKind::Audio, self.audio_count);
            }
        });
    }

    fn actions(
        &self,
        ui: &mut Ui,
        kind: RackKind,
        display: &str,
        chain: usize,
        chains: &[ChainDetails],
        edit: &mut RackEditor<'_>,
    ) {
        let count = chains.len();
        ui.horizontal_wrapped(|ui| {
            for (label, destination) in [
                ("Move chain up", chain.checked_sub(1)),
                ("Move chain down", (chain + 1 < count).then_some(chain + 1)),
            ] {
                if ui
                    .add_enabled(destination.is_some(), egui::Button::new(label))
                    .clicked()
                    && let Some(index) = destination
                {
                    edit.apply(RackEdit::MoveChain { chain, index });
                }
            }
            let target = if kind == RackKind::Drum {
                drum::first_free(chains, drum::FIRST_NOTE..=drum::LAST_NOTE)
            } else {
                Some(0)
            };
            let label = if kind == RackKind::Drum {
                "Duplicate pad"
            } else {
                "Duplicate chain"
            };
            if ui
                .add_enabled(
                    count < chain_limit(kind) && target.is_some(),
                    egui::Button::new(label),
                )
                .clicked()
            {
                // The copy follows its source, so a series rack keeps its order (RackCore.cpp:289).
                let index = chain + 1;
                edit.apply(RackEdit::DuplicateChain { chain, index });
                if kind == RackKind::Drum
                    && let Some(note) = target
                {
                    edit.apply(RackEdit::SetChainTrigger { chain: index, note });
                }
            }
            let label = if kind == RackKind::Drum {
                "Remove pad"
            } else {
                "Remove chain"
            };
            if ui
                .add_enabled(
                    kind != RackKind::Midi || count > 1,
                    egui::Button::new(label),
                )
                .on_disabled_hover_text(loc("A MIDI Effect Rack needs at least one chain."))
                .clicked()
            {
                edit.remove(display.into(), RackEdit::RemoveChain { chain });
            }
        });
    }

    fn mix(&self, ui: &mut Ui, kind: RackKind, chain: usize, edit: &mut RackEditor<'_>) {
        let midi = kind == RackKind::Midi;
        let mut mix = Mix::default();
        let (volume, control) = if midi {
            let scale = Scaled {
                label: "Velocity scale",
                value: self.velocity_scale,
                range: 0.0..=2.0,
                scale: Scale::Send,
                reset: 1.0,
            };
            (scale, RackControl::VelocityScale(chain))
        } else {
            let gain = Scaled::gain("Chain gain", self.gain);
            (gain, RackControl::Gain(chain))
        };
        let gain = volume.show(ui, edit.held(control), |volume| mix.volume = Some(volume));
        if !midi {
            edit.controller_menu(&gain, |rack| ControllerTarget::ChainGain(rack, chain));
        }
        if midi {
            let held = Some(edit.held(RackControl::Transpose(chain)));
            integer(
                ui,
                "Transpose",
                self.transpose,
                -48..=48,
                held,
                |transpose| mix.transpose = Some(transpose as i16),
            );
        } else {
            let held = edit.held(RackControl::Pan(chain));
            let pan = Scaled {
                label: "Chain pan",
                value: self.pan,
                range: -1.0..=1.0,
                // RackCardView.Drum.cs 880 and RackCard.RightPanel.cs 60-61.
                scale: if kind == RackKind::Drum {
                    Scale::PadPan
                } else {
                    Scale::Pan
                },
                reset: 0.0,
            };
            pan.show(ui, held, |pan| mix.pan = Some(pan));
        }
        ui.horizontal_wrapped(|ui| {
            for (solo, label, value, change) in [
                (false, "Mute chain", self.mute, &mut mix.mute),
                (true, "Solo chain", self.solo, &mut mix.solo),
            ] {
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                if edit.outer_chain.is_none()
                    && crate::midi_monitor::rack_learn::select(
                        ui,
                        if kind == RackKind::Drum {
                            if solo { "Solo pad" } else { "Mute pad" }
                        } else {
                            label
                        },
                        edit.stamp,
                        crate::midi_monitor::rack_learn::Target {
                            rack: edit.rack,
                            chain,
                            solo,
                        },
                    )
                {
                    continue;
                }
                let button = check(ui, label, value, |value| *change = Some(value));
                edit.switch_menu(&button, chain, solo);
            }
        });
        if mix != Mix::default() {
            edit.apply(RackEdit::SetChainMix {
                chain,
                volume: mix.volume,
                pan: mix.pan,
                mute: mix.mute,
                solo: mix.solo,
                transpose: mix.transpose,
            });
        }
    }

    fn pad_controls(&self, ui: &mut Ui, chain: usize, edit: &mut RackEditor<'_>) {
        integer(ui, "Choke group", self.choke, 0..=8, None, |choke| {
            edit.apply(RackEdit::SetChainPad {
                chain,
                choke: Some(choke as u8),
                tune: None,
                decay: None,
            });
        });
        let held = Some(edit.held(RackControl::Tune(chain)));
        integer(ui, "Pad tune", self.tune, -48..=48, held, |tune| {
            edit.apply(RackEdit::SetChainPad {
                chain,
                choke: None,
                tune: Some(tune as i16),
                decay: None,
            });
        });
        let held = edit.held(RackControl::Decay(chain));
        let decay = Scaled {
            label: "Pad decay",
            value: self.decay,
            range: 0.0..=1.0,
            scale: Scale::PadDecay,
            reset: 1.0,
        };
        decay.show(ui, held, |decay| {
            edit.apply(RackEdit::SetChainPad {
                chain,
                choke: None,
                tune: None,
                decay: Some(decay),
            });
        });
    }

    fn zones(&self, ui: &mut Ui, kind: RackKind, chain: usize, edit: &mut RackEditor<'_>) {
        if kind == RackKind::Drum {
            integer(ui, "Pad note", self.trigger, 0..=127, None, |note| {
                edit.apply(RackEdit::SetChainTrigger {
                    chain,
                    note: note as u8,
                });
            });
            self.pad_controls(ui, chain, edit);
            return;
        }
        let key = if kind == RackKind::Audio {
            [None; 2]
        } else {
            zone(ui, "Key", self.key)
        };
        let velocity = if kind == RackKind::Audio {
            [None; 2]
        } else {
            zone(ui, "Velocity", self.velocity)
        };
        let select = match kind {
            RackKind::Audio => zone(ui, "Select", self.velocity),
            RackKind::Midi => zone(ui, "Select", self.select),
            RackKind::Instrument | RackKind::Drum => [None; 2],
        };
        if key != [None; 2] || velocity != [None; 2] || select != [None; 2] {
            edit.apply(RackEdit::SetChainZone {
                chain,
                key,
                velocity,
                select,
            });
        }
    }
}

#[derive(Default, PartialEq)]
struct Mix {
    volume: Option<f64>,
    pan: Option<f64>,
    mute: Option<bool>,
    solo: Option<bool>,
    transpose: Option<i16>,
}

fn add_effect(
    ui: &mut Ui,
    edit: &mut RackEditor<'_>,
    rack: RackKind,
    chain: usize,
    kind: DeviceKind,
    count: usize,
) {
    let label = if kind == DeviceKind::Midi {
        "Add chain MIDI effect"
    } else {
        "Add chain audio effect"
    };
    if let Some(builtin_kind) = device_menu(
        ui,
        label,
        kind,
        count < CHILD_LIMIT,
        |code| match kind {
            DeviceKind::Audio => code != 5,
            DeviceKind::Midi => !matches!(code, 6 | 7),
            DeviceKind::Instrument => false,
        },
        |ui| {
            if kind == DeviceKind::Audio {
                rack_plugin_menu(ui, edit, rack, chain);
            }
        },
    ) {
        edit.apply(RackEdit::AddChild {
            chain,
            kind,
            builtin_kind,
        });
    }
}

fn rack_plugin_menu(ui: &mut Ui, edit: &RackEditor<'_>, kind: RackKind, chain: usize) {
    ui.separator();
    ui.menu_button(loc("Plug-ins"), |ui| {
        let mut plugins: Vec<_> = edit
            .plugins
            .iter()
            .filter(|plugin| !plugin.instrument && edit.plugin_visibility.enabled(plugin.id))
            .collect();
        plugins.sort_by(|left, right| left.name.cmp(&right.name));
        if plugins.is_empty() {
            ui.label(loc("No approved effect plug-ins available."));
            return;
        }
        ui.label(loc("Rack plug-ins are added bypassed."));
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .show(ui, |ui| {
                for plugin in plugins {
                    let label = format!("{} ({})", plugin.name, Format::of(plugin.id).label());
                    if ui.push_id(plugin.id, |ui| ui.button(label)).inner.clicked() {
                        device_drop::Source::Plugin(
                            DeviceKind::Audio,
                            plugin.id,
                            plugin.name.clone(),
                        )
                        .queue(
                            ui.ctx(),
                            edit.stamp,
                            device_drop::Target::Rack {
                                track: edit.track,
                                rack: RackTarget {
                                    device: edit.rack,
                                    outer_chain: edit.outer_chain,
                                    kind,
                                    placement: RackPlacement::Chain(chain),
                                },
                            },
                        );
                        ui.close();
                    }
                }
            });
    });
}

fn device_menu(
    ui: &mut Ui,
    label: &str,
    kind: DeviceKind,
    enabled: bool,
    accept: impl Fn(i32) -> bool,
    tail: impl FnOnce(&mut Ui),
) -> Option<i32> {
    ui.add_enabled_ui(enabled, |ui| {
        ui.menu_button(label, |ui| {
            let selected = egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    for (code, slug) in available_devices(kind) {
                        if accept(code) && ui.button(device_name(slug)).clicked() {
                            ui.close();
                            return Some(code);
                        }
                    }
                    None
                })
                .inner;
            tail(ui);
            selected
        })
        .inner
        .flatten()
    })
    .inner
}

fn rename_key() -> egui::Id {
    egui::Id::new("rack-rename")
}

pub(super) fn chain_row_id(rack: DeviceId, chain: usize) -> egui::Id {
    egui::Id::new(("rack-chain-name", rack, chain))
}

/// Asks for the name of the row in place. The next `takes_rename` of that row answers.
pub(super) fn ask_rename(ctx: &egui::Context, row: egui::Id) {
    ctx.data_mut(|data| data.insert_temp(rename_key(), row));
    ctx.request_repaint();
}

/// The second click of a double click closes the row that the first one opened.
pub(super) fn keep_open(ui: &Ui, header: egui::Id) {
    use egui::collapsing_header::CollapsingState;
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), header, false);
    state.set_open(true);
    state.store(ui.ctx());
}

fn takes_rename(ui: &Ui, row: egui::Id) -> bool {
    let key = rename_key();
    ui.data_mut(|data| {
        let asked = data.get_temp::<egui::Id>(key) == Some(row);
        if asked {
            data.remove::<egui::Id>(key);
        }
        asked
    })
}

/// `start` opens the field for typing, with the whole name selected.
pub(super) fn edit_name(
    ui: &mut Ui,
    label: &str,
    original: &str,
    stamp: Stamp,
    start: bool,
) -> Option<String> {
    ui.push_id(label, |ui| {
        let key = ui.id().with("name-draft");
        let base = (stamp.generation, stamp.revision);
        let mut value = ui
            .data(|data| data.get_temp::<((u64, u64), String)>(key))
            .filter(|(saved, _)| *saved == base && !start)
            .map_or_else(|| original.to_owned(), |(_, value)| value);
        let mut commit = false;
        ui.horizontal_wrapped(|ui| {
            let heading = ui.label(label);
            let entry = ui
                .add(
                    egui::TextEdit::singleline(&mut value)
                        .desired_width(140.0)
                        .char_limit(1024),
                )
                .labelled_by(heading.id);
            if start {
                entry.request_focus();
                mixer::select_all(ui, entry.id, &value);
            }
            if entry.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                value = original.to_owned();
            }
            commit = (entry.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                || ui
                    .add_enabled(value != original, egui::Button::new("Apply name"))
                    .clicked();
        });
        if commit && value != original {
            ui.data_mut(|data| data.remove::<((u64, u64), String)>(key));
            return Some(value);
        }
        ui.data_mut(|data| {
            if value == original {
                data.remove::<((u64, u64), String)>(key);
            } else {
                data.insert_temp(key, (base, value));
            }
        });
        None
    })
    .inner
}

fn scalar(
    ui: &mut Ui,
    label: &str,
    value: f32,
    range: RangeInclusive<f64>,
    held: Audition,
    set: impl FnOnce(f64),
) -> egui::Response {
    indexed_scalar(ui, label, value, range, (held, 0), set)
}

fn indexed_scalar(
    ui: &mut Ui,
    label: &str,
    value: f32,
    range: RangeInclusive<f64>,
    (held, index): (Audition, usize),
    set: impl FnOnce(f64),
) -> egui::Response {
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::secondary(label));
        let (changed, response, touch) =
            mixer::number_response_with_touch(ui, f64::from(value), range, 0.01, 3, label);
        if held.follow(&response, index, touch)
            && let Some(value) = changed
        {
            set(value);
        }
        response
    })
    .inner
}

/// The top of a volume in Nota's racks, +6 dB (RackCardView.Drum.cs 877-878).
const LOUDEST: f64 = 1.995_262_314_968_879_5;

/// A value that is written and typed on a scale of its own. A double-click on its name resets it.
struct Scaled {
    label: &'static str,
    value: f32,
    range: RangeInclusive<f64>,
    scale: Scale,
    reset: f64,
}

impl Scaled {
    fn gain(label: &'static str, value: f32) -> Self {
        Self {
            label,
            value,
            range: 0.0..=LOUDEST,
            scale: Scale::Gain,
            reset: 1.0,
        }
    }

    fn show(self, ui: &mut Ui, held: Audition, set: impl FnOnce(f64)) -> egui::Response {
        let value = f64::from(self.value);
        ui.horizontal_wrapped(|ui| {
            let name = egui::Label::new(theme::secondary(self.label)).sense(egui::Sense::click());
            let reset = crate::workspace_ui::pointer_double_click(&ui.add(name));
            let (range, scale) = (self.range, self.scale);
            let (changed, response, touch) =
                mixer::scaled_response_with_touch(ui, value, range, scale, self.label);
            let changed = if held.follow(&response, 0, touch) {
                changed
            } else {
                None
            };
            let reset = (reset && value != self.reset).then_some(self.reset);
            if let Some(value) = changed.or(reset) {
                set(value);
            }
            response
        })
        .inner
    }
}

fn integer(
    ui: &mut Ui,
    label: &str,
    value: i32,
    range: RangeInclusive<i32>,
    held: Option<Audition>,
    set: impl FnOnce(i32),
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::secondary(label));
        let (changed, response, touch) = mixer::number_response_with_touch(
            ui,
            f64::from(value),
            f64::from(*range.start())..=f64::from(*range.end()),
            1.0,
            0,
            label,
        );
        // The saved value drops the fraction that a slow drag passes through.
        let touch = touch.map(|(value, released)| (value.trunc(), released));
        if held.is_none_or(|held| held.follow(&response, 0, touch))
            && let Some(value) = changed
        {
            set(value as i32);
        }
    });
}

fn zone(ui: &mut Ui, label: &str, bounds: [i32; 2]) -> [Option<u8>; 2] {
    let mut changed = [None; 2];
    let [low, high] = bounds;
    integer(ui, &format!("{label} low"), low, 0..=high, None, |low| {
        changed[0] = Some(low as u8)
    });
    integer(
        ui,
        &format!("{label} high"),
        high,
        low..=127,
        None,
        |high| changed[1] = Some(high as u8),
    );
    changed
}

fn check(ui: &mut Ui, label: &str, mut value: bool, set: impl FnOnce(bool)) -> egui::Response {
    let response = ui.checkbox(&mut value, label);
    if response.changed() {
        set(value);
    }
    response
}
