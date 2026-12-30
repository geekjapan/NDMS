// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::Duration;

use eframe::egui::{self, Ui};
use ndms_project::ProjectDocument;
use ndms_racks::{Child, EmbeddedSample, RackKind, RackState};
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, Stamp, TrackId};
use serde_json::{Value, json};

use super::{
    Card, Chain, builtin_kind, device_name, mosaic,
    parameters::{Parameter, parameters, rack_parameter_groups},
    registered_slug, sampler,
    window::{ChildAddress as WindowChild, ChildOpen, DockControls, rack_child_open_controls},
};
use crate::theme;

mod authoring;
mod child_interaction;
mod lane;
pub(crate) use authoring::drum::take_audition as take_drum_audition;
use authoring::{ChainControls, ConfirmRackEdit, RackControls, RackEditor};

type LoadResult = Result<RackDetails, String>;

/// A device in a chain of a rack on the track.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RackChild {
    pub rack: DeviceId,
    pub chain: usize,
    pub stage: DeviceKind,
    pub slot: usize,
}

/// What is selected inside a rack on the track, as RackCard.Clipboard.cs:34-60 keeps it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RackPlace {
    /// A chain's instrument card, which takes no selection, or a device that is gone.
    Nothing,
    Chain(usize),
    Device {
        chain: usize,
        stage: DeviceKind,
        slot: usize,
    },
}

#[derive(Default)]
pub(super) struct RackInspector {
    pending: Option<(CacheKey, Receiver<LoadResult>)>,
    loaded: Option<(CacheKey, LoadResult)>,
    pending_focus: Option<(CacheKey, DockControls)>,
    confirmation: Option<ConfirmRackEdit>,
    pub(super) pending_custom: Option<crate::custom_devices::Action>,
    mapping: Option<(DeviceId, usize)>,
    pub(super) place: Option<(DeviceId, RackPlace)>,
}

pub(super) struct RackSurface<'a> {
    pub(super) dock: Option<DockControls>,
    pub(super) meters: Option<&'a crate::playback::DeviceMeters>,
    pub(super) plugins: &'a [ndms_plugins::PluginDescriptor],
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(super) hosted: Option<&'a mut super::plugins::PluginInspector>,
    pub(super) plugin_visibility: &'a crate::settings::plugin_visibility::Visibility,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    stamp: Stamp,
    device: DeviceId,
}

impl RackInspector {
    #[cfg(test)]
    pub(super) fn hold_previous_read(
        &mut self,
        stamp: Stamp,
        device: DeviceId,
    ) -> impl FnOnce() + use<> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.pending = Some((CacheKey { stamp, device }, receiver));
        self.loaded = None;
        move || drop(sender)
    }

    pub(super) fn refresh(&mut self, doc: &ProjectDocument, stamp: Stamp, card: Option<Card<'_>>) {
        self.mapping = self
            .mapping
            .filter(|(rack, _)| card.is_some_and(|card| card.id == *rack));
        self.pending_focus = self.pending_focus.filter(|(key, _)| {
            key.stamp == stamp && card.is_some_and(|selected| selected.id == key.device)
        });
        if let Some((key, receiver)) = &self.pending {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("Rack reader stopped.".into()),
            };
            self.loaded = Some((*key, result));
            self.pending = None;
        }
        let Some((card, kind)) = card.and_then(|card| rack_kind(card).map(|kind| (card, kind)))
        else {
            return;
        };
        let key = CacheKey {
            stamp,
            device: card.id,
        };
        if self
            .loaded
            .as_ref()
            .is_some_and(|(loaded, _)| *loaded == key)
        {
            return;
        }
        let reference = match &card.value["state"] {
            serde_json::Value::Null => None,
            serde_json::Value::String(path) => Some(path.clone()),
            _ => {
                self.loaded = Some((key, Err("Invalid rack state reference.".into())));
                return;
            }
        };
        let doc = doc.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        match std::thread::Builder::new()
            .name("ndms-rack-inspector".into())
            .spawn(move || {
                let result = ndms_racks::read_state(&doc, kind, reference.as_deref())
                    .map(|state| RackDetails::from_state(&state))
                    .map_err(|error| error.to_string());
                let _ = sender.send(result);
            }) {
            Ok(_) => self.pending = Some((key, receiver)),
            Err(error) => self.loaded = Some((key, Err(error.to_string()))),
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        chain: Chain<'_>,
        card: Card<'_>,
        commands: &mut Vec<Command>,
        mut surface: RackSurface<'_>,
    ) -> Option<ChildOpen> {
        let mut open = None;
        let key = CacheKey {
            stamp: chain.session.stamp(),
            device: card.id,
        };
        if let Some((saved, mut focus)) = self.pending_focus.take()
            && saved == key
            && let Some(dock) = surface.dock
            && !dock.restoring_child()
        {
            focus.language = dock.language;
            surface.dock = Some(focus.for_card(card, chain));
        }
        match self.loaded.as_ref().filter(|(cached, _)| *cached == key) {
            Some((_, Ok(details))) => {
                #[cfg(any(
                    target_os = "macos",
                    all(
                        any(windows, target_os = "linux"),
                        any(target_arch = "x86_64", target_arch = "aarch64")
                    )
                ))]
                let hosted = surface.hosted.take();
                let mut edit = RackEditor::new(
                    card,
                    chain.session,
                    chain.track,
                    commands,
                    &mut self.confirmation,
                    &mut self.pending_custom,
                    &surface,
                );
                #[cfg(any(
                    target_os = "macos",
                    all(
                        any(windows, target_os = "linux"),
                        any(target_arch = "x86_64", target_arch = "aarch64")
                    )
                ))]
                {
                    edit.hosted = hosted;
                }
                let dock = surface
                    .dock
                    .or_else(|| Some(DockControls::window(chain.language)));
                edit.mapping = self
                    .mapping
                    .filter(|(rack, _)| *rack == card.id)
                    .map(|(_, index)| index);
                let place = self.place.filter(|(rack, _)| *rack == card.id);
                edit.place = place.map(|(_, place)| place);
                details.show(ui, &mut edit, None, dock, &mut open);
                self.mapping = edit.mapping.map(|index| (card.id, index));
                if let Some(place) = edit.place {
                    self.place = Some((card.id, place));
                }
            }
            Some((_, Err(error))) => {
                ui.label(egui::RichText::new(error).color(theme::role("Warning")));
            }
            None => {
                self.pending_focus = surface
                    .dock
                    .filter(|dock| dock.restoring_child())
                    .map(|dock| (key, dock));
                ui.spinner();
                ui.label(theme::secondary(crate::settings::loc(
                    "Reading saved rack…",
                )));
                ui.ctx().request_repaint_after(Duration::from_millis(30));
            }
        }
        open
    }

    pub(super) fn show_detached_drum(
        &mut self,
        ui: &mut Ui,
        chain: Chain<'_>,
        card: Card<'_>,
        outer_chain: usize,
        commands: &mut Vec<Command>,
        mut surface: RackSurface<'_>,
    ) -> Option<ChildOpen> {
        let key = CacheKey {
            stamp: chain.session.stamp(),
            device: card.id,
        };
        match self.loaded.as_ref().filter(|(cached, _)| *cached == key) {
            Some((_, Ok(details))) => {
                let nested = details
                    .chains
                    .get(outer_chain)?
                    .devices
                    .iter()
                    .find_map(|child| child.rack.as_ref())?;
                #[cfg(any(
                    target_os = "macos",
                    all(
                        any(windows, target_os = "linux"),
                        any(target_arch = "x86_64", target_arch = "aarch64")
                    )
                ))]
                let hosted = surface.hosted.take();
                let mut root = RackEditor::new(
                    card,
                    chain.session,
                    chain.track,
                    commands,
                    &mut self.confirmation,
                    &mut self.pending_custom,
                    &surface,
                );
                #[cfg(any(
                    target_os = "macos",
                    all(
                        any(windows, target_os = "linux"),
                        any(target_arch = "x86_64", target_arch = "aarch64")
                    )
                ))]
                {
                    root.hosted = hosted;
                }
                let mut open = None;
                super::clipboard::show_notice(ui, chain.session);
                nested.show(
                    ui,
                    &mut root.nested(outer_chain),
                    Some(outer_chain),
                    surface.dock,
                    &mut open,
                );
                open
            }
            Some((_, Err(error))) => {
                ui.label(egui::RichText::new(error).color(theme::role("Warning")));
                None
            }
            None => {
                ui.spinner();
                ui.ctx().request_repaint_after(Duration::from_millis(30));
                None
            }
        }
    }

    /// The Custom Audio Effect of a chain in a window of its own, with the same review.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_detached_custom(
        &mut self,
        ui: &mut Ui,
        chain: Chain<'_>,
        card: Card<'_>,
        (outer_chain, index, slot): (Option<usize>, usize, usize),
        bypassed: bool,
        commands: &mut Vec<Command>,
        surface: RackSurface<'_>,
    ) {
        let mut root = RackEditor::new(
            card,
            chain.session,
            chain.track,
            commands,
            &mut self.confirmation,
            &mut self.pending_custom,
            &surface,
        );
        match outer_chain {
            Some(outer) => root.nested(outer).show_custom(ui, index, slot, bypassed),
            None => root.show_custom(ui, index, slot, bypassed),
        }
    }

    pub(super) fn request_removal(
        &mut self,
        stamp: Stamp,
        track: TrackId,
        name: String,
        commands: Vec<Command>,
    ) {
        self.confirmation = Some(ConfirmRackEdit::remove(stamp, track, name, commands));
    }

    /// Moves an open confirmation from the inspector that was in front.
    pub(super) fn take_confirmation(&mut self, from: &mut Self) {
        self.confirmation = from.confirmation.take();
    }

    pub(super) fn has_confirmation(&self) -> bool {
        self.confirmation.is_some()
    }

    pub(super) fn cancel_confirmation(&mut self) {
        self.confirmation = None;
    }

    pub(super) fn show_confirmation(
        &mut self,
        ctx: &egui::Context,
        session: &ProjectSession,
        track: TrackId,
        commands: &mut Vec<Command>,
    ) {
        if let Some(confirmation) = self.confirmation.take() {
            let first = commands.len();
            self.confirmation = confirmation.show(ctx, session.stamp(), track, commands);
            for command in &commands[first..] {
                if let Command::EditRack {
                    rack,
                    edit: RackEdit::RemoveChild { .. },
                } = command
                {
                    self.place = Some((*rack, RackPlace::Nothing));
                }
            }
        }
    }
}

pub(super) fn rack_kind(card: Card<'_>) -> Option<RackKind> {
    builtin_rack(card.stage, card.value)
}

pub(super) fn builtin_rack(stage: DeviceKind, value: &Value) -> Option<RackKind> {
    match (stage, builtin_kind(stage, value)) {
        (DeviceKind::Instrument, Some(3)) => Some(RackKind::Instrument),
        (DeviceKind::Instrument, Some(4)) => Some(RackKind::Drum),
        (DeviceKind::Audio, Some(5)) => Some(RackKind::Audio),
        (DeviceKind::Midi, Some(6)) => Some(RackKind::Midi),
        _ => None,
    }
}

struct RackDetails {
    chains: Vec<ChainDetails>,
    controls: RackControls,
    factory_kit_id: Option<&'static str>,
}

struct ChainDetails {
    name: String,
    audible: bool,
    devices: Vec<ChildDetails>,
    controls: ChainControls,
    drum_wave: Option<Vec<[f32; 2]>>,
}

impl ChainDetails {
    fn title(&self) -> egui::RichText {
        let name = egui::RichText::new(&self.name);
        if self.audible {
            name
        } else {
            name.color(theme::color(theme::SUBTLE))
        }
    }
}

struct ChildDetails {
    name: String,
    rack: Option<RackDetails>,
    address: Option<ChildAddress>,
    parameters: Result<Vec<Parameter>, String>,
    /// Kind and parameters in the form a track device has them.
    value: Arc<Value>,
    bypassed: bool,
    may_activate: bool,
    custom: bool,
    plugin: Option<ndms_plugins::PluginId>,
    /// The device kind and whether its key can be one part of a track.
    sidechain: Option<(i32, bool)>,
    editor_builtin: Option<i32>,
    can_copy: bool,
}

#[derive(Clone, Copy)]
struct ChildAddress {
    kind: DeviceKind,
    slot: usize,
    count: usize,
}

impl RackDetails {
    fn from_state(rack: &RackState) -> Self {
        let any_solo = rack.chains.iter().any(|chain| chain.solo);
        let chains = rack
            .chains
            .iter()
            .enumerate()
            .map(|(index, chain)| {
                let name = if !chain.name.is_empty() {
                    chain.name.clone()
                } else if rack.kind == RackKind::Drum && chain.trigger >= 0 {
                    format!("Pad {}", chain.trigger)
                } else {
                    format!("Chain {}", index + 1)
                };
                let mut devices = child_devices(&chain.midi, DeviceKind::Midi).collect::<Vec<_>>();
                if chain.instrument.kind >= 0 || !chain.instrument.plugin_id.is_empty() {
                    devices.push(child_device(
                        &chain.instrument,
                        ChildAddress {
                            kind: DeviceKind::Instrument,
                            slot: 0,
                            count: 1,
                        },
                        chain.sampler.as_ref(),
                    ));
                }
                devices.extend(child_devices(&chain.effects, DeviceKind::Audio));
                ChainDetails {
                    name,
                    audible: !chain.mute && (!any_solo || chain.solo),
                    devices,
                    controls: ChainControls::from_state(rack, chain),
                    drum_wave: chain
                        .sampler
                        .as_ref()
                        .filter(|_| rack.kind == RackKind::Drum)
                        .and_then(authoring::drum::wave_peaks),
                }
            })
            .collect::<Vec<_>>();
        Self {
            controls: RackControls::from_state(rack, &chains),
            chains,
            factory_kit_id: (rack.kind == RackKind::Drum)
                .then(|| ndms_session::FactoryKitRecipe::identify_rack(rack))
                .flatten(),
        }
    }

    fn show(
        &self,
        ui: &mut Ui,
        edit: &mut RackEditor<'_>,
        outer_chain: Option<usize>,
        dock: Option<DockControls>,
        open: &mut Option<ChildOpen>,
    ) {
        if self.controls.kind == RackKind::Drum {
            authoring::drum::show(ui, self, edit, outer_chain, dock, open);
            return;
        }
        let readback = edit.readback(ui);
        self.controls.show(ui, &self.chains, edit);
        if self.chains.is_empty() {
            ui.label(theme::secondary(crate::settings::loc("No chains.")));
        }
        for (index, chain) in self.chains.iter().enumerate() {
            let level = readback
                .and_then(|data| data.chain_level(index))
                .unwrap_or(0.);
            let id = ui.make_persistent_id(("rack-chain", edit.device(), index));
            let state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                id,
                false,
            );
            let (mut clicked, mut rename) = (false, false);
            let mut header = state.show_header(ui, |ui| {
                let title = chain.row(ui, index, level, edit);
                clicked = title.clicked();
                rename = crate::workspace_ui::pointer_double_click(&title);
                title
            });
            if clicked {
                header.toggle();
                edit.select(RackPlace::Chain(index));
            }
            rename &= edit.mapping.is_none();
            if rename {
                header.set_open(true);
            }
            let (toggle, row, _) = header.body(|ui| {
                if edit.mapping.is_some() {
                    self.controls.map_mix(ui, index, &chain.controls, edit);
                } else {
                    chain.controls.show(
                        ui,
                        self.controls.kind,
                        &chain.name,
                        index,
                        &self.chains,
                        edit,
                    );
                }
                self.show_children(ui, index, edit, outer_chain, dock, open);
            });
            let title = row.inner.union(toggle).with_new_rect(row.response.rect);
            child_interaction::chain_row(ui, &title, self.controls.kind, &self.chains, index, edit);
            if rename {
                // The row takes the keyboard focus above, so the name asks for it afterwards.
                authoring::ask_rename(ui.ctx(), authoring::chain_row_id(edit.device(), index));
            }
            edit.browser_drop(
                ui,
                title.rect,
                self.controls.kind,
                crate::browser::device_drop::RackPlacement::Chain(index),
            );
            if self.controls.kind == RackKind::Instrument && chain.controls.instrument == 1 {
                crate::browser::ClipSample::drop_on(
                    ui,
                    title.rect,
                    ndms_session::PreparedSampleTarget::RackChain {
                        rack: edit.device(),
                        chain: index,
                    },
                );
            }
        }
        self.controls.show_status(ui, readback);
    }
    /// The devices of a chain from left to right (RackCard.Chains.cs:478-548).
    fn show_children(
        &self,
        ui: &mut Ui,
        index: usize,
        edit: &mut RackEditor<'_>,
        outer_chain: Option<usize>,
        dock: Option<DockControls>,
        open: &mut Option<ChildOpen>,
    ) {
        lane::show(ui, (edit.device(), outer_chain, index), |ui, in_lane| {
            self.show_lane(ui, in_lane, index, edit, outer_chain, dock, open);
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn show_lane(
        &self,
        ui: &mut Ui,
        in_lane: bool,
        index: usize,
        edit: &mut RackEditor<'_>,
        outer_chain: Option<usize>,
        dock: Option<DockControls>,
        open: &mut Option<ChildOpen>,
    ) {
        let chain = &self.chains[index];
        for (slot, child) in chain.devices.iter().enumerate() {
            lane::card(ui, in_lane, slot, child, |ui| {
                let Some(address) = child.address else {
                    ui.add(egui::Label::new(theme::secondary(&child.name)).wrap());
                    return;
                };
                let mut body = |ui: &mut Ui, edit: &mut RackEditor<'_>| {
                    if edit.mapping.is_some() {
                        self.controls.map_child(ui, index, address, child, edit);
                        return;
                    }
                    if address.kind != DeviceKind::Instrument {
                        child_actions(ui, index, address, child, edit);
                    }
                    if child.custom {
                        edit.show_custom(ui, index, address.slot, child.bypassed);
                        return;
                    }
                    if let Some(key) = child.sidechain {
                        edit.sidechain(ui, index, address.slot, key);
                    }
                    if let Some(plugin) = child.plugin {
                        let slot = (address.kind == DeviceKind::Audio).then_some(address.slot);
                        edit.show_hosted(ui, index, slot, plugin, child.bypassed);
                    }
                    if address.kind == DeviceKind::Instrument
                        && child.editor_builtin == Some(mosaic::KIND)
                        && mosaic::init_button(
                            ui,
                            dock.map_or(crate::settings::Language::English, |dock| dock.language),
                        )
                    {
                        edit.apply(RackEdit::EditMosaic {
                            chain: index,
                            edit: ndms_session::MosaicEdit::ResetCard,
                        });
                    }
                    match &child.parameters {
                        Ok(params) => {
                            let session = edit.session();
                            let audition = edit.audition(index, address.kind, address.slot);
                            let scope = edit.child(index, address, child.value.clone());
                            scope.scope(ui, |ui| {
                                rack_parameter_groups(
                                    ui,
                                    session,
                                    params,
                                    audition,
                                    |parameter, value| {
                                        edit.apply(RackEdit::SetDeviceParameter {
                                            chain: index,
                                            kind: address.kind,
                                            slot: address.slot,
                                            index: parameter,
                                            value,
                                        });
                                    },
                                );
                            });
                        }
                        Err(error) => {
                            ui.label(egui::RichText::new(error).color(theme::role("Warning")));
                        }
                    }
                    if let Some(nested) = &child.rack {
                        nested.show(ui, &mut edit.nested(index), Some(index), dock, open);
                    }
                };
                if address.kind == DeviceKind::Instrument {
                    let title = collapse_title(ui, &child.name);
                    let card = ui.collapsing(title, |ui| body(ui, edit));
                    if card.header_response.clicked() {
                        edit.select(RackPlace::Nothing);
                    }
                } else {
                    child_interaction::header(
                        ui,
                        self.controls.kind,
                        chain,
                        index,
                        child,
                        address,
                        in_lane,
                        edit,
                        body,
                    );
                }
                if edit.mapping.is_some() {
                    return;
                }
                let location = WindowChild::Rack {
                    outer_chain,
                    chain: index,
                    stage: address.kind,
                    slot: address.slot,
                };
                if let Some(builtin) = child.editor_builtin
                    && let Some(request) = rack_child_open_controls(
                        ui,
                        &child.name,
                        location,
                        location.rack_modes(self.controls.kind, builtin),
                        dock,
                    )
                {
                    *open = Some(request);
                }
            });
        }
        if chain.devices.is_empty() {
            ui.label(theme::secondary(crate::settings::loc("No devices.")));
        }
    }
}

fn collapse_title(ui: &Ui, title: impl Into<egui::WidgetText>) -> egui::WidgetText {
    let spacing = ui.spacing();
    let width = (ui.available_width() - spacing.indent - spacing.button_padding.x).max(0.0);
    title
        .into()
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            width,
            egui::TextStyle::Button,
        )
        .into()
}

fn child_actions(
    ui: &mut Ui,
    chain: usize,
    address: ChildAddress,
    child: &ChildDetails,
    edit: &mut RackEditor<'_>,
) {
    let ChildAddress { kind, slot, count } = address;
    let place = |slot| RackPlace::Device {
        chain,
        stage: kind,
        slot,
    };
    ui.horizontal_wrapped(|ui| {
        let mut bypassed = child.bypassed;
        if ui
            .add_enabled(
                !bypassed || child.may_activate,
                egui::Checkbox::new(&mut bypassed, "Bypass device"),
            )
            .on_disabled_hover_text(crate::settings::loc(
                "This device cannot be activated from the rack inspector.",
            ))
            .changed()
        {
            edit.apply(RackEdit::SetChildBypass {
                chain,
                kind,
                slot,
                bypassed,
            });
        }
        for (label, target) in [
            ("Move up", slot.checked_sub(1)),
            ("Move down", (slot + 1 < count).then_some(slot + 1)),
        ] {
            if ui
                .add_enabled(target.is_some(), egui::Button::new(label))
                .clicked()
                && let Some(index) = target
            {
                edit.apply(RackEdit::MoveChild {
                    chain,
                    kind,
                    slot,
                    index,
                });
                edit.select(place(index));
            }
        }
        if ui
            .add_enabled(
                count < authoring::CHILD_LIMIT,
                egui::Button::new(crate::settings::loc("Duplicate device")),
            )
            .clicked()
        {
            edit.apply(RackEdit::DuplicateChild {
                chain,
                kind,
                slot,
                index: count,
            });
            edit.select(place(count));
        }
        if ui.button(crate::settings::loc("Remove device")).clicked() {
            edit.remove(
                child.name.clone(),
                RackEdit::RemoveChild { chain, kind, slot },
            );
        }
    });
}

fn child_devices(children: &[Child], kind: DeviceKind) -> impl Iterator<Item = ChildDetails> + '_ {
    children.iter().enumerate().map(move |(slot, child)| {
        child_device(
            child,
            ChildAddress {
                kind,
                slot,
                count: children.len(),
            },
            None,
        )
    })
}

fn child_device(
    child: &Child,
    address: ChildAddress,
    sample: Option<&EmbeddedSample>,
) -> ChildDetails {
    let stage = address.kind;
    let custom = stage == DeviceKind::Audio && child.kind == 28 && child.plugin_id.is_empty();
    let rack = child.payload.rack();
    let mut name = child_name(child, stage);
    if child.bypassed {
        name.push_str(" · Bypassed");
    }
    let plugin = (matches!(stage, DeviceKind::Audio | DeviceKind::Instrument) && child.kind == -1)
        .then(|| child.plugin_id.parse().ok())
        .flatten();
    let parameters = if matches!(stage, DeviceKind::Audio | DeviceKind::Instrument)
        && !child.plugin_id.is_empty()
        && plugin.is_none()
    {
        Err("Unsupported plug-in. Saved state is retained.".into())
    } else if custom {
        Ok(Vec::new())
    } else if child.plugin_id.is_empty() && rack.is_none() {
        if stage == DeviceKind::Instrument && matches!(child.kind, 0..=2 | 5..=11 | 13..=18) {
            let state = child.payload.bytes().filter(|bytes| !bytes.is_empty());
            let params = if child.kind == sampler::KIND
                && let Some(sample) = sample
            {
                ndms_instruments::sampler_controls(&sample.editor_settings(), state)
            } else {
                ndms_instruments::parameter_values(child.kind, state)
            }
            .map_err(|error| error.to_string());
            parameters(stage, &json!({"kind": child.kind}), Some(&params))
        } else {
            child_parameters(child, stage)
        }
    } else {
        Ok(Vec::new())
    };
    let drum_gui = stage == DeviceKind::Instrument
        && child.kind == 4
        && rack.is_some_and(|rack| rack.kind == RackKind::Drum);
    let can_detach = child.plugin_id.is_empty()
        && match stage {
            DeviceKind::Instrument => {
                drum_gui
                    || ndms_instruments::REGISTRATIONS
                        .iter()
                        .any(|entry| entry.kind == child.kind)
            }
            _ => custom || parameters.as_ref().is_ok_and(|values| !values.is_empty()),
        };
    let address = (can_detach
        || stage != DeviceKind::Instrument
        || !child.plugin_id.is_empty()
        || rack.is_some()
        || parameters
            .as_ref()
            .is_ok_and(|parameters| !parameters.is_empty()))
    .then_some(address);
    let may_activate = child.plugin_id.is_empty()
        && rack.is_none()
        && parameters
            .as_ref()
            .is_ok_and(|parameters| !parameters.is_empty());
    ChildDetails {
        name,
        bypassed: child.bypassed,
        sidechain: (stage == DeviceKind::Audio
            && child.plugin_id.is_empty()
            && DeviceKind::builtin_sidechain(child.kind))
        .then(|| {
            let parts = DeviceKind::builtin_sidechain_part(child.kind, |index| {
                child.params.get(index).copied()
            });
            (child.kind, parts)
        }),
        may_activate: may_activate || custom,
        custom,
        plugin,
        editor_builtin: can_detach.then_some(child.kind),
        can_copy: ndms_session::DeviceSnapshot::supports_rack_child(stage, child),
        rack: rack.map(RackDetails::from_state),
        address,
        value: Arc::new(child_node(child, stage)),
        parameters,
    }
}

fn child_node(child: &Child, stage: DeviceKind) -> Value {
    let values = (stage == DeviceKind::Midi)
        .then(|| child_midi_values(child).ok())
        .flatten();
    let params = values.as_deref().unwrap_or(&child.params);
    json!({"kind": child.kind, "builtinKind": child.kind, "params": params})
}

/// The device's own name, without its state.
pub(super) fn child_name(child: &Child, stage: DeviceKind) -> String {
    if !child.plugin_id.is_empty() {
        child.plugin_id.clone()
    } else if let Some(rack) = child.payload.rack() {
        match rack.kind {
            RackKind::Instrument => "Instrument Rack",
            RackKind::Drum => "Drum Rack",
            RackKind::Audio => "Audio Effect Rack",
            RackKind::Midi => "MIDI Effect Rack",
        }
        .into()
    } else if stage == DeviceKind::Audio && child.kind == 28 {
        "Custom Audio Effect".into()
    } else if let Some(slug) = registered_slug(stage, child.kind) {
        device_name(slug)
    } else {
        format!("Unrecognized device ({})", child.kind)
    }
}

/// The knobs for a device in a chain, in the order of its card.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(super) fn child_controls(
    document: &ProjectDocument,
    state: &RackState,
    address: RackChild,
) -> Vec<crate::midi_monitor::DeviceKnob> {
    let RackChild { stage, slot, .. } = address;
    let Some((chain, child)) = child_at(state, address.chain, stage, slot) else {
        return Vec::new();
    };
    if !child.plugin_id.is_empty() || child.payload.rack().is_some() {
        return Vec::new();
    }
    let controls = if stage == DeviceKind::Instrument {
        let row = ChildAddress {
            kind: stage,
            slot,
            count: 1,
        };
        let device = child_device(child, row, chain.sampler.as_ref());
        let mut controls = device.parameters.unwrap_or_default();
        controls.retain(|parameter| parameter.automatable(child.kind));
        controls
    } else {
        let params = match stage {
            DeviceKind::Midi => child_midi_values(child).unwrap_or_default(),
            _ => child.params.clone(),
        };
        let node = json!({"kind": child.kind, "builtinKind": child.kind, "params": params});
        super::parameters::surface_controls(document, stage, &node)
    };
    let knobs = controls.into_iter();
    knobs
        .map(|parameter| parameter.child_knob(address, child.kind))
        .collect()
}

/// A device of a chain, and the chain it is in.
pub(super) fn child_at(
    state: &RackState,
    chain: usize,
    stage: DeviceKind,
    slot: usize,
) -> Option<(&ndms_racks::Chain, &Child)> {
    let chain = state.chains.get(chain)?;
    let child = match stage {
        DeviceKind::Midi => chain.midi.get(slot)?,
        DeviceKind::Audio => chain.effects.get(slot)?,
        DeviceKind::Instrument => (slot == 0).then_some(&chain.instrument)?,
    };
    Some((chain, child))
}

pub(super) fn child_midi_values(child: &Child) -> Result<Vec<f32>, String> {
    let Some(kind) = super::midi_kind(child.kind) else {
        return Ok(Vec::new());
    };
    if child.payload.bytes().is_none_or(|bytes| !bytes.is_empty()) {
        return Err("Editing MIDI child binary state is unavailable.".into());
    }
    if child.params.len() > kind.param_count() {
        return Err("Unexpected MIDI child parameter count.".into());
    }
    // Rack children keep constructor defaults for omitted slots.
    Ok((0..kind.param_count())
        .filter_map(|index| {
            child
                .params
                .get(index)
                .copied()
                .or_else(|| kind.param(index).map(|info| info.default))
        })
        .collect())
}

pub(super) fn child_parameters(child: &Child, stage: DeviceKind) -> Result<Vec<Parameter>, String> {
    let values = match stage {
        DeviceKind::Midi => child_midi_values(child)?,
        DeviceKind::Audio
            if u32::try_from(child.kind).is_ok_and(ndms_effects::builtin_is_supported) =>
        {
            child.params.clone()
        }
        _ => return Ok(Vec::new()),
    };
    parameters(
        stage,
        &json!({"kind": child.kind, "builtinKind": child.kind, "params": values}),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_racks::Chain;
    use ndms_session::{Command, ProjectSession, TrackKind};
    use serde_json::json;

    use crate::devices_editor::{
        DeviceEditor,
        tests::{frame, frame_at_height, frame_with_events, test_context, text_position},
    };

    fn open_rack(session: &ProjectSession, id: ndms_session::DeviceId) -> DeviceEditor {
        let mut inspector = RackInspector::default();
        inspector.refresh(
            session.document(),
            session.stamp(),
            Some(Card {
                id,
                stage: DeviceKind::Audio,
                slot: 0,
                value: &session.document().manifest()["tracks"][0]["devices"][0],
            }),
        );
        let (key, receiver) = inspector.pending.take().unwrap();
        let details = receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        inspector.loaded = Some((key, Ok(details)));

        DeviceEditor {
            selected: Some(id),
            racks: inspector,
            ..DeviceEditor::default()
        }
    }

    fn custom_rack_session() -> ProjectSession {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Review".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 5,
                    index: 0,
                }],
            )
            .unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let edit = |edit| Command::EditRack { rack, edit };
        session
            .apply(
                session.stamp(),
                &[
                    edit(RackEdit::AddChain {
                        instrument_kind: None,
                    }),
                    edit(RackEdit::AddChild {
                        chain: 0,
                        kind: DeviceKind::Audio,
                        builtin_kind: 28,
                    }),
                ],
            )
            .unwrap();
        session
    }

    #[test]
    fn f2356_rack_card_reviews_the_saved_effect_before_approval() {
        use crate::custom_devices::{Action, Target};
        let session = custom_rack_session();
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let mut editor = open_rack(&session, rack);
        let ctx = test_context();
        for title in [
            "Chain 1",
            "Custom Audio Effect",
            "Review saved source",
            "Approve this version",
        ] {
            assert!(editor.poll_custom_action().is_none());
            let (shapes, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 1400.);
            let position = text_position(&shapes, title);
            let (_, commands) =
                frame_at_height(&ctx, &mut editor, &session, track, Some(position), 1400.);
            assert!(commands.is_empty());
        }
        let Some(Action::Approve { stamp, review }) = editor.poll_custom_action() else {
            panic!("no approval")
        };
        assert_eq!(stamp, session.stamp());
        assert!(matches!(
            review.target,
            Target::Rack {
                chain: 0,
                slot: 0,
                outer_chain: None,
                ..
            }
        ));
        assert!(review.source.contains("gain: percent(100)"));
    }

    #[test]
    fn f2372_rack_slider_shows_its_lane_and_writes_one_drag() {
        use crate::devices_editor::tests::frame_with_events_at_height;
        use crate::{Action, Desktop, Workspace, control_automation};
        use egui::{Event, PointerButton, pos2};
        let ctx = test_context();
        ctx.enable_accesskit();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(
            custom_rack_session().document().clone(),
            &ctx,
            false,
        ));
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let before = session.document().manifest().clone();
        let mut editor = open_rack(session, rack);
        for title in ["Chain 1", "Custom Audio Effect"] {
            let (shapes, _) = frame_at_height(&ctx, &mut editor, session, track, None, 1400.);
            let position = text_position(&shapes, title);
            frame_at_height(&ctx, &mut editor, session, track, Some(position), 1400.);
        }
        let mut frame = |app: &mut Desktop, events| {
            let session = &app.workspace.as_ref().unwrap().session;
            let stamp = session.stamp();
            let (output, commands) =
                frame_with_events_at_height(&ctx, &mut editor, session, track, events, 1400.);
            app.record_parameter_drags(&ctx);
            if !commands.is_empty() {
                app.dispatch(Action::PanelCommands(stamp, commands), &ctx);
            }
            output
        };
        let output = frame(&mut app, vec![]);
        let gain = text_position(&output.shapes, "gain");
        let slider = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::Slider)
            .filter_map(|(_, node)| node.bounds())
            .filter(|bounds| bounds.y0 > f64::from(gain.y))
            .min_by(|a, b| a.y0.total_cmp(&b.y0))
            .expect("gain slider");
        let at = |fraction: f64| {
            pos2(
                (slider.x0 + fraction * (slider.x1 - slider.x0)) as f32,
                ((slider.y0 + slider.y1) * 0.5) as f32,
            )
        };
        let press = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mid = at(0.5);
        let secondary = PointerButton::Secondary;
        let primary = PointerButton::Primary;
        frame(
            &mut app,
            vec![
                Event::PointerMoved(mid),
                press(mid, secondary, true),
                press(mid, secondary, false),
            ],
        );
        let show = text_position(&frame(&mut app, vec![]).shapes, "Show automation");
        frame(
            &mut app,
            vec![
                Event::PointerMoved(show),
                press(show, primary, true),
                press(show, primary, false),
            ],
        );
        let (stamp, control_automation::Request::Show(owner, target)) =
            control_automation::take(&ctx).unwrap()
        else {
            panic!("missing lane action")
        };
        let workspace = app.workspace.as_mut().unwrap();
        assert_eq!(workspace.session.stamp(), stamp);
        assert_eq!(owner, Some(track));
        assert!(
            matches!(target,ndms_session::AutomationTarget::RackCustom{rack:id,..} if id==rack)
        );
        assert!(workspace.arrangement.reveal_automation_control(
            &workspace.session,
            &workspace.song,
            owner,
            target
        ));
        assert!(workspace.arrangement.follow_automation_control(
            &workspace.session,
            &workspace.song,
            target
        ));
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 1.;
        let start = at(0.95);
        frame(
            &mut app,
            vec![Event::PointerMoved(start), press(start, primary, true)],
        );
        frame(&mut app, vec![Event::PointerMoved(mid)]);
        app.playback.beat = 2.;
        let end = at(0.25);
        frame(&mut app, vec![Event::PointerMoved(end)]);
        frame(&mut app, vec![press(end, primary, false)]);
        let session = &app.workspace.as_ref().unwrap().session;
        let lane = &session.document().manifest()["tracks"][0]["automation"][0];
        assert_eq!(lane["target"], 2, "{lane}");
        assert_eq!(lane["chain"], 0);
        assert_eq!(lane["slot"], 0);
        assert_eq!(lane["paramIndex"], 0);
        let points = lane["points"].as_array().unwrap();
        assert!(
            points
                .iter()
                .any(|p| p["beat"] == 1. && (0.4..0.6).contains(&p["value"].as_f64().unwrap())),
            "{points:?}"
        );
        assert!(points.last().unwrap()["value"].as_f64().unwrap() < 0.4);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &before
        );
    }

    #[test]
    fn edits_and_duplicates_a_child_in_a_staged_native_rack() {
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains.push(Chain {
            name: "Test chain".into(),
            effects: vec![Child {
                kind: 4,
                bypassed: true,
                ..Child::default()
            }],
            ..Chain::default()
        });
        let doc = ProjectDocument::new();
        let (doc, reference) = doc.with_plugin_state(&rack.encode().unwrap()).unwrap();
        let mut session = ProjectSession::new(doc);
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Rack check".into(),
                }],
            )
            .unwrap();
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"][0]["devices"] = json!([{"builtinKind": 5, "state": reference}]);
        session.replace(session.document().with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let ctx = test_context();
        let mut editor = open_rack(&session, id);
        let details = editor.racks.loaded.as_ref().unwrap().1.as_ref().unwrap();
        assert_eq!(details.chains[0].name, "Test chain");
        assert_eq!(details.chains[0].devices[0].name, "Utility · Bypassed");
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let chain = text_position(&shapes, "Test chain");
        frame(&ctx, &mut editor, &session, track, Some(chain));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let child = text_position(&shapes, "Utility · Bypassed");
        frame(&ctx, &mut editor, &session, track, Some(child));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let gain = text_position(&shapes, "0.000");
        frame(&ctx, &mut editor, &session, track, Some(gain));
        let (_, mut edits) = frame_with_events(
            &ctx,
            &mut editor,
            &session,
            track,
            vec![
                egui::Event::Text("6.0".into()),
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(matches!(
            edits.as_slice(),
            [Command::SetRackDeviceParameter {
                rack, chain: 0, kind: DeviceKind::Audio, slot: 0, index: 0, value: 6.0,
            }] if *rack == id
        ));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let duplicate = text_position(&shapes, "Duplicate device");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(duplicate));
        assert!(matches!(
            commands.as_slice(),
            [Command::DuplicateRackChild {
                rack, chain: 0, kind: DeviceKind::Audio, slot: 0, index: 1,
            }] if *rack == id
        ));
        edits.extend(commands);
        let duplicate = text_position(&shapes, "Duplicate chain");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(duplicate));
        assert!(matches!(
            commands.as_slice(),
            [Command::DuplicateRackChain { rack, chain: 0, index: 1 }] if *rack == id
        ));
        edits.extend(commands);
        session.apply(session.stamp(), &edits).unwrap();
        let changed = session.rack_state(id).unwrap();
        assert_eq!(changed.chains[0].effects.len(), 2);
        assert_eq!(changed.chains[0].effects[1].params[0], 6.0);
        assert_eq!(changed.chains.len(), 2);
        assert_eq!(changed.chains[1].effects[0], changed.chains[0].effects[0]);
    }
}

#[cfg(test)]
mod interaction_tests;
