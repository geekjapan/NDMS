// SPDX-License-Identifier: AGPL-3.0-only
// Detached chain device controls follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

use eframe::egui::{self, Ui};
use ndms_engine::{RackAddress, RackControl};
use ndms_project::ProjectDocument;
use ndms_racks::{HostedEffectAddress, RackKind};
use ndms_session::{
    Command, DeviceId, DeviceKind, ProjectSession, RackChildAddress, RackChildId, RackEdit,
    RhythmEdit, Stamp, TrackId,
};
use serde_json::{Value, json};

use super::{Card, Chain, controls};
use crate::{
    devices_editor::{
        aurora, device_name,
        effect_panel::preview::Audition,
        grain, mosaic,
        parameters::{Parameter, parameters, rack_child::RackChild, rack_parameter_groups},
        registered_slug, rhythm, sampler, sidechain, twin,
    },
    settings::Language,
    theme,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::devices_editor) enum ChildAddress {
    Rack {
        outer_chain: Option<usize>,
        chain: usize,
        stage: DeviceKind,
        slot: usize,
    },
    Rhythm {
        voice: u8,
        index: u8,
    },
}

#[derive(Clone, Copy)]
pub(in crate::devices_editor) struct ChildOpen {
    pub(in crate::devices_editor) address: ChildAddress,
    pub(in crate::devices_editor) mode: PageMode,
}

type PresetId = Option<&'static str>;

const CUSTOM_EFFECT: i32 = 28;

/// The preset last chosen for each device inside a rack, whether or not it has a window open.
#[derive(Default)]
pub(super) struct Presets(HashMap<(DeviceId, RackChildId), Chosen>);

#[derive(Default)]
struct Chosen {
    /// Undo and redo show the names that belong to these documents.
    known: VecDeque<(Weak<ProjectDocument>, PresetId)>,
    last: PresetId,
}

impl Presets {
    /// The preset of the device in this document. Edits elsewhere leave it as it was.
    pub(super) fn of(&mut self, session: &ProjectSession, child: &ChildWindow) -> PresetId {
        let chosen = self.0.get_mut(&child.key())?;
        let document = session.document_identity();
        if let Some((_, preset)) = chosen.known.iter().find(|(old, _)| old.ptr_eq(&document)) {
            chosen.last = *preset;
        } else {
            chosen.remember(document, chosen.last);
        }
        chosen.last
    }

    fn set(&mut self, session: &ProjectSession, child: &ChildWindow, preset: PresetId) {
        self.0
            .entry(child.key())
            .or_default()
            .remember(session.document_identity(), preset);
    }
}

impl Chosen {
    fn remember(&mut self, document: Weak<ProjectDocument>, preset: PresetId) {
        self.last = preset;
        match self.known.iter_mut().find(|(old, _)| old.ptr_eq(&document)) {
            Some((_, old)) => *old = preset,
            None => {
                self.known.push_front((document, preset));
                self.known.truncate(256);
            }
        }
    }
}

pub(super) struct ChildWindow {
    /// The rack, or the Rhythm instrument, of the track.
    parent: DeviceId,
    rhythm: bool,
    child: RackChildId,
    /// The title and the size that the window had last.
    pub(super) shown: (String, [f32; 2]),
    pub(super) mode: PageMode,
    pub(super) entry_mode: PageMode,
    page: Option<(Weak<ProjectDocument>, ChildAddress, Page)>,
    pending: Option<(Stamp, Vec<Command>, PresetId)>,
}

impl ChildWindow {
    pub(super) fn new(
        session: &ProjectSession,
        parent: DeviceId,
        address: ChildAddress,
        mode: PageMode,
    ) -> Option<Self> {
        Some(Self {
            parent,
            rhythm: matches!(address, ChildAddress::Rhythm { .. }),
            child: session.rack_child_id(parent, address.in_session())?,
            shown: (String::new(), [480.0, 600.0]),
            mode,
            entry_mode: mode,
            page: None,
            pending: None,
        })
    }

    fn key(&self) -> (DeviceId, RackChildId) {
        (self.parent, self.child)
    }

    /// Where edits, undo and redo have taken the device. `None` while it is not in its rack.
    pub(super) fn address(&self, session: &ProjectSession) -> Option<ChildAddress> {
        let RackChildAddress {
            outer_chain,
            chain,
            kind,
            slot,
        } = session.rack_child_address(self.parent, self.child)?;
        Some(if self.rhythm {
            ChildAddress::Rhythm {
                voice: u8::try_from(chain).ok()?,
                index: u8::try_from(slot).ok()?,
            }
        } else {
            ChildAddress::Rack {
                outer_chain,
                chain,
                stage: kind,
                slot,
            }
        })
    }

    pub(super) fn resolve(
        &mut self,
        address: ChildAddress,
        parent: Card<'_>,
        chain: Chain<'_>,
    ) -> Option<&Page> {
        let current = chain.session.document_identity();
        if self
            .page
            .as_ref()
            .is_none_or(|(known, at, _)| !known.ptr_eq(&current) || *at != address)
        {
            self.page = Some((current, address, address.resolve(parent, chain)?));
        }
        self.page.as_ref().map(|(_, _, page)| page)
    }

    pub(super) fn expect_edit(&mut self, stamp: Stamp, commands: &[Command], preset: PresetId) {
        if !commands.is_empty() {
            self.pending = Some((stamp, commands.to_vec(), preset));
        }
    }

    pub(super) fn finish_edit(
        &mut self,
        presets: &mut Presets,
        session: &ProjectSession,
        stamp: Stamp,
        commands: &[Command],
    ) {
        if let Some((_, _, preset)) = self
            .pending
            .take_if(|(expected, saved, _)| *expected == stamp && saved.as_slice() == commands)
        {
            presets.set(session, self, preset);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::devices_editor) enum PageMode {
    Gui,
    Params,
}

impl PageMode {
    fn labels(self, language: Language) -> (&'static str, &'static str) {
        match self {
            Self::Gui => (
                "GUI",
                controls::localized(
                    language,
                    "Dedicated device editor",
                    "専用デバイスエディター",
                ),
            ),
            Self::Params => (
                controls::localized(language, "Params", "パラメーター"),
                controls::localized(language, "Device parameters", "デバイスパラメーター"),
            ),
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, language: Language) {
        for mode in [Self::Gui, Self::Params] {
            let (caption, help) = mode.labels(language);
            let response = ui.selectable_value(self, mode, caption).on_hover_text(help);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    response.enabled(),
                    *self == mode,
                    help,
                )
            });
        }
    }
}

enum NativePanel {
    Chamber(Box<ndms_effects::ChamberIrPreview>),
    /// The stored loop.
    Strata(Arc<[u8]>),
    Mosaic(Option<usize>, usize),
    Aurora(Vec<u8>),
    Twin(Vec<u8>),
    Sampler(sampler::RackSample),
    Rhythm(ndms_session::RackRhythm),
}

pub(super) struct Context<'a> {
    pub(super) effect_request: &'a mut Option<crate::devices_editor::EffectTarget>,
    pub(super) address: ChildAddress,
    pub(super) chain: Chain<'a>,
    pub(super) parent: Card<'a>,
    pub(super) meters: Option<&'a crate::playback::DeviceMeters>,
}

/// The editors of this window. They hold the sample or the table of its device.
pub(super) struct Editors<'a> {
    pub(super) aurora: &'a mut aurora::Editor,
    pub(super) grain: &'a mut grain::Editor,
    pub(super) sampler: &'a mut sampler::Editor,
    pub(super) mosaic: &'a mut mosaic::Editor,
    pub(super) playhead: f64,
}

pub(super) struct Page {
    pub(super) name: String,
    pub(super) location: String,
    pub(super) stage: DeviceKind,
    pub(super) builtin: i32,
    pub(super) view: Option<(usize, bool)>,
    pub(super) bypass: Option<(bool, bool)>,
    pub(super) drum_rack: Option<usize>,
    /// The chain and the slot of a Custom Audio Effect, below the chain of a Drum Rack.
    pub(super) custom: Option<(Option<usize>, usize, usize)>,
    panel: Option<NativePanel>,
    params: Result<Vec<Parameter>, String>,
    generic: Option<Vec<Parameter>>,
    value: Arc<Value>,
}

impl Page {
    pub(super) fn has_gui(&self) -> bool {
        self.drum_rack.is_some()
            || self.params.as_ref().is_ok_and(|params| !params.is_empty())
                && (self.panel.is_some() || has_dedicated_panel(self.stage, self.builtin))
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        mode: PageMode,
        context: Context<'_>,
        commands: &mut Vec<Command>,
        editors: Editors<'_>,
    ) {
        let child = context.address.rack_child(&context, self);
        let draw = |ui: &mut Ui| self.show_page(ui, mode, context, commands, editors);
        match child {
            Some(child) => child.scope(ui, draw),
            None => draw(ui),
        }
    }

    fn show_page(
        &self,
        ui: &mut Ui,
        mode: PageMode,
        context: Context<'_>,
        commands: &mut Vec<Command>,
        editors: Editors<'_>,
    ) {
        if self.bypass.is_some_and(|(bypassed, _)| bypassed) {
            ui.label(theme::secondary(loc("Bypassed")));
        }
        match &self.params {
            Ok(params) if mode == PageMode::Gui && self.has_gui() => {
                self.show_gui(ui, context, params, commands, editors);
            }
            Ok(params) => {
                let Context {
                    address,
                    chain,
                    parent,
                    ..
                } = context;
                let params = self.generic.as_deref().unwrap_or(params);
                let audition = address.audition(parent, chain);
                ui.push_id(chain.session.stamp().revision, |ui| {
                    rack_parameter_groups(ui, chain.session, params, audition, |index, value| {
                        let values = vec![(index, value as f32)];
                        if matches!(self.panel, Some(NativePanel::Sampler(_))) {
                            address.write_sampler(parent, None, None, values, commands);
                        } else {
                            address.write(parent, chain, values, None, commands);
                        }
                    });
                    if params.is_empty() {
                        ui.label(theme::secondary(loc("No editable parameters.")));
                    }
                });
            }
            Err(error) => {
                ui.label(egui::RichText::new(error).color(theme::role("Warning")));
            }
        };
    }

    fn show_gui(
        &self,
        ui: &mut Ui,
        Context {
            address,
            chain,
            parent,
            meters,
            effect_request,
        }: Context<'_>,
        params: &[Parameter],
        commands: &mut Vec<Command>,
        editors: Editors<'_>,
    ) {
        use crate::devices_editor::{
            bass, consort, effect_panel, envelope, filter_graph, flux, keys, midi_kind, midi_panel,
            operator, pendulum, pentad, physical, synth, twin, volt,
        };

        let id = rack_child_device();
        let card = Card {
            id,
            stage: self.stage,
            slot: 0,
            value: &self.value,
        };
        let rack = meters.and_then(|m| address.instrument_readback(chain, m));
        let mut edits = Vec::new();
        ui.push_id("child-gui", |ui| match self.stage {
            DeviceKind::Audio => {
                let destination = match address {
                    ChildAddress::Rack {
                        outer_chain,
                        chain,
                        slot,
                        ..
                    } if self.builtin == 20 => {
                        Some(ndms_session::PreparedSampleTarget::RackChamber {
                            rack: parent.id,
                            outer_chain,
                            chain,
                            slot,
                        })
                    }
                    _ => None,
                };
                if address.key_host(parent).is_some()
                    && sidechain::card_picks_source(self.builtin)
                    && !effect_panel::is_compact(card, None)
                {
                    sidechain::card(ui, chain.session, chain.track, card, &mut edits);
                }
                let audition = address.audition(parent, chain);
                let view = match destination.clone() {
                    Some(destination) => {
                        let ir = match &self.panel {
                            Some(NativePanel::Chamber(ir)) => Some(ir.as_ref()),
                            _ => None,
                        };
                        effect_panel::View::RackChamber(destination, ir, audition)
                    }
                    None if self.builtin == 15 && matches!(address, ChildAddress::Rack { .. }) => {
                        let saved = match &self.panel {
                            Some(NativePanel::Strata(saved)) => Some(saved),
                            _ => None,
                        };
                        effect_panel::View::RackStrata(saved, audition)
                    }
                    None => effect_panel::View::Child(audition),
                };
                let live = meters
                    .filter(|_| parent.value["bypassed"] != true && self.value["bypassed"] != true)
                    .and_then(|m| address.effect_readback(parent, chain, m));
                let mut with_rate = Vec::new();
                let params = match live {
                    Some(live) if self.builtin == 12 => {
                        with_rate.extend_from_slice(params);
                        if let Some(control) = with_rate.iter_mut().find(|p| p.index == 1) {
                            control.set_crush_rate(live.rate);
                        }
                        &with_rate
                    }
                    _ => params,
                };
                let request = effect_panel::show(
                    ui,
                    card,
                    chain.session,
                    params,
                    &mut edits,
                    live.map(|live| (live.rate, live.observer)),
                    Some(view),
                );
                let file_request = match request {
                    Some(effect_panel::Request::LoadIr(path)) => {
                        destination.map(|target| effect_panel::Request::LoadRackIr(target, path))
                    }
                    Some(
                        request @ (effect_panel::Request::ExportWave(..)
                        | effect_panel::Request::ExportWavePrepared(..)
                        | effect_panel::Request::ExportMono(..)),
                    ) => Some(effect_panel::Request::ExportChild(Box::new(request))),
                    // The project stores the loop, so the application follows the command.
                    Some(effect_panel::Request::DeviceAction(action)) if self.builtin == 15 => {
                        let bypassed =
                            parent.value["bypassed"] == true || self.value["bypassed"] == true;
                        address.strata(parent).map(|(target, rack)| {
                            effect_panel::Request::RackStrata {
                                target,
                                rack,
                                bypassed,
                                action,
                            }
                        })
                    }
                    Some(effect_panel::Request::DeviceAction(action)) => {
                        let refusal = match live.and_then(|live| live.actions) {
                            None => Some("The device did not take the command"),
                            Some(actions)
                                if actions.enqueue(
                                    action.id as i32,
                                    action.index,
                                    action.value,
                                ) =>
                            {
                                None
                            }
                            Some(_) if self.builtin == 4 => Some("Meter reset queue full"),
                            Some(_) => Some("Device action queue full"),
                        };
                        if let Some(reason) = refusal {
                            let color = theme::color(theme::WARNING);
                            ui.label(egui::RichText::new(reason).color(color));
                        } else if (self.builtin, action.id) == (4, 1)
                            && card.value["params"][0].as_f64().unwrap_or_default() != 0.0
                        {
                            edits.push(Command::SetDeviceParameter {
                                device: id,
                                index: 0,
                                value: 0.0,
                            });
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(request) = file_request {
                    *effect_request = Some(crate::devices_editor::EffectTarget {
                        stamp: chain.session.stamp(),
                        track: chain.track,
                        device: parent.id,
                        slot: parent.slot,
                        request,
                    });
                }
            }
            DeviceKind::Midi => {
                if let Some(kind) = midi_kind(self.builtin) {
                    let live = meters
                        .filter(|_| {
                            parent.value["bypassed"] != true && self.value["bypassed"] != true
                        })
                        .and_then(|m| address.midi_readback(parent, chain, m));
                    midi_panel::show(ui, card, chain, kind, live, (true, None), &mut edits);
                }
            }
            DeviceKind::Instrument => {
                // Use one scope read per card. Reading a second time would consume the peak latch.
                let mut values = [0.; ndms_instruments::GRAIN_SCOPE_VALUES];
                let count = rack.map_or(0, |(rack, i)| rack.instrument_scope(i, &mut values));
                let scope = &values[..count];
                let wheels = rack.and_then(|(rack, i)| rack.wheels(i));
                let actions = rack.and_then(|(rack, i)| rack.instrument_actions(i));
                let rate = rack.and(meters).map(crate::playback::DeviceMeters::rate);
                // A rack instrument has no output tap, so its spectra stay empty.
                let live = rate.map(|rate| (scope, rate, &[][..]));
                match self.builtin {
                    0 => synth::show(ui, card, chain, params, &mut edits, live, false),
                    sampler::KIND => {
                        if let (
                            Some(NativePanel::Sampler(sample)),
                            ChildAddress::Rack {
                                outer_chain,
                                chain: index,
                                ..
                            },
                        ) = (&self.panel, address)
                        {
                            let destination =
                                ndms_session::PreparedSampleTarget::RackSamplerPopup {
                                    rack: parent.id,
                                    outer_chain,
                                    chain: index,
                                };
                            editors.sampler.show(
                                ui,
                                card,
                                chain,
                                params,
                                &mut edits,
                                sampler::Target::Rack {
                                    sample,
                                    scope,
                                    lfo: rack
                                        .and_then(|(rack, chain)| rack.lfo_playback(chain, 0, 0)),
                                    wheels,
                                    actions,
                                    position: rack
                                        .and_then(|(rack, chain)| rack.sampler_position(chain)),
                                    pitch_wheel: rack
                                        .and_then(|(rack, chain)| rack.pitch_wheel(chain))
                                        .map(volt::wheel::Route::Rack),
                                    destination: &destination,
                                },
                            );
                        }
                    }
                    physical::KIND => {
                        let live = (scope, rate.unwrap_or_default());
                        physical::show(ui, card, chain, params, &mut edits, live);
                    }
                    aurora::KIND => {
                        if let Some(NativePanel::Aurora(bytes)) = &self.panel {
                            editors.aurora.show(
                                ui,
                                card,
                                chain,
                                params,
                                &mut edits,
                                aurora::Source::Rack(
                                    bytes,
                                    scope,
                                    wheels,
                                    rack.and_then(|(rack, i)| rack.pitch_wheel(i))
                                        .map(volt::wheel::Route::Rack),
                                ),
                            );
                        }
                    }
                    volt::KIND => {
                        let live = volt::Live {
                            scope,
                            wheels,
                            spectrum: None,
                            pitch_wheel: rack
                                .and_then(|(rack, i)| rack.pitch_wheel(i))
                                .map(volt::wheel::Route::Rack),
                        };
                        volt::show(ui, card, chain, params, &mut edits, live, self.view);
                    }
                    bass::KIND => {
                        let live = volt::Live {
                            scope,
                            wheels,
                            spectrum: None,
                            pitch_wheel: rack
                                .and_then(|(rack, i)| rack.pitch_wheel(i))
                                .map(volt::wheel::Route::Rack),
                        };
                        bass::show(ui, card, chain, params, &mut edits, live);
                    }
                    pendulum::KIND => {
                        let live = ndms_instruments::PendulumSnapshot::read(scope);
                        pendulum::show(ui, card, chain, params, &mut edits, live, actions);
                    }
                    grain::KIND => {
                        let source = grain::Source::Rack {
                            sampler: address.grain_sample(parent),
                            scope,
                            rate,
                        };
                        editors
                            .grain
                            .show(ui, card, chain, params, source, &mut edits);
                    }
                    flux::KIND => flux::show(
                        ui,
                        card,
                        chain,
                        params,
                        &mut edits,
                        rack.map(|_| scope),
                        (false, editors.playhead),
                    ),
                    operator::KIND => {
                        let wheel = rack
                            .and_then(|(rack, i)| rack.pitch_wheel(i))
                            .map(volt::wheel::Route::Rack);
                        operator::show(
                            ui,
                            card,
                            chain,
                            params,
                            &mut edits,
                            operator::Live {
                                voices: rack
                                    .and_then(|(rack, i)| u32::try_from(rack.voice_count(i)?).ok()),
                                actions,
                                scope,
                                spectrum: None,
                                pitch_wheel: wheel,
                            },
                        );
                    }
                    pentad::KIND => {
                        pentad::show(
                            ui,
                            card,
                            chain,
                            params,
                            &mut edits,
                            volt::Live {
                                scope,
                                wheels,
                                spectrum: None,
                                pitch_wheel: rack
                                    .and_then(|(rack, i)| rack.pitch_wheel(i))
                                    .map(volt::wheel::Route::Rack),
                            },
                        );
                    }
                    consort::KIND => {
                        let live = volt::Live {
                            scope,
                            wheels,
                            spectrum: None,
                            pitch_wheel: rack
                                .and_then(|(rack, i)| rack.pitch_wheel(i))
                                .map(volt::wheel::Route::Rack),
                        };
                        consort::show(ui, card, chain, params, &mut edits, live);
                    }
                    keys::KIND => {
                        keys::show(ui, card, chain, params, &mut edits, scope);
                    }
                    twin::KIND => {
                        envelope::show(ui, card, chain, params, &mut edits, scope);
                        if let Some(NativePanel::Twin(state)) = &self.panel {
                            let live = twin::Live {
                                scope,
                                input: rack.and_then(|(rack, i)| rack.twin_input(i)),
                                actions,
                                lfos: twin::lfos(|part, lfo| {
                                    rack.and_then(|(rack, i)| rack.lfo_playback(i, part, lfo))
                                }),
                            };
                            let source = ndms_session::twin::TwinSource::Chain(state);
                            twin::show(ui, card, chain, params, &mut edits, source, live);
                        }
                        let graph = filter_graph::Live {
                            spectrum: None,
                            scope,
                        };
                        filter_graph::show(ui, card, chain, params, &mut edits, graph);
                    }
                    rhythm::KIND => {
                        if let Some(NativePanel::Rhythm(state)) = &self.panel {
                            let live = rhythm::Live {
                                waveform: &mut sampler::source::Source::default(),
                                scope,
                                actions: rack.and_then(|(rack, i)| rack.instrument_actions(i)),
                            };
                            let host = rhythm::Host::Rack(state, address.audition(parent, chain));
                            rhythm::show(ui, card, chain, params, &mut edits, live, host);
                        }
                    }
                    mosaic::KIND => {
                        if let Some(NativePanel::Mosaic(outer_chain, index)) = self.panel {
                            editors.mosaic.show(
                                ui,
                                chain.session,
                                mosaic::Target::Rack {
                                    rack: parent.id,
                                    outer_chain,
                                    chain: index,
                                },
                                params,
                                commands,
                                mosaic::Live {
                                    scope,
                                    loaded: rack.and_then(|(rack, i)| rack.mosaic(i)),
                                },
                            );
                        }
                    }
                    _ => {}
                }
                if matches!(self.builtin, 13 | mosaic::KIND) {
                    envelope::show(ui, card, chain, params, &mut edits, scope);
                    let live = filter_graph::Live {
                        spectrum: None,
                        scope,
                    };
                    filter_graph::show(ui, card, chain, params, &mut edits, live);
                }
            }
        });
        let audition = address.audition(parent, chain);
        for (index, value, released) in crate::record::parameters::take_touches_of(ui.ctx(), id) {
            audition.number_touch(ui.ctx(), index, value, released);
        }
        let mut values: Vec<(usize, f32)> = Vec::new();
        let mut set = |index, value| {
            if !address.supports_parameter(self.builtin, index) {
                return;
            }
            if let Some(existing) = values.iter_mut().find(|entry| entry.0 == index) {
                existing.1 = value;
            } else {
                values.push((index, value));
            }
        };
        let mut root = None;
        let mut program = None;
        for edit in edits {
            match edit {
                Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                } if device == id => set(index, value as f32),
                Command::SetBuiltinDeviceParameters { values, .. } => {
                    for (index, value) in values {
                        set(index, value as f32);
                    }
                }
                // A Twin part takes its sound from a preset, without a tag for the device.
                Command::ApplyDevicePreset { patch, .. } if self.builtin == twin::KIND => {
                    for (index, value) in patch.values.into_iter().enumerate() {
                        if let Some(value) = value {
                            set(index, value);
                        }
                    }
                }
                Command::EditTwin { edit, .. } => {
                    if let ChildAddress::Rack {
                        outer_chain, chain, ..
                    } = address
                    {
                        let edit = RackEdit::EditTwin { chain, edit };
                        commands.push(rack_command(parent.id, outer_chain, edit));
                    }
                }
                Command::SetDeviceSidechain { device, source } if device == id => {
                    address.write_key(parent, source, (None, None), commands);
                }
                Command::SetTrackSidechain {
                    device_index: Some(_),
                    source,
                    part,
                    tap_pre,
                    gain_db,
                    ..
                } if self.stage == DeviceKind::Audio => {
                    address.write_key(parent, source, (part, tap_pre), commands);
                    if let (
                        Some(gain_db),
                        ChildAddress::Rack {
                            outer_chain,
                            chain,
                            slot,
                            ..
                        },
                    ) = (gain_db, address)
                    {
                        commands.push(rack_command(
                            parent.id,
                            outer_chain,
                            RackEdit::SetSidechainGain {
                                chain,
                                slot,
                                gain_db,
                            },
                        ));
                    }
                }
                Command::EditAuroraWavetable { device, osc, edit }
                    if device == id && matches!(self.panel, Some(NativePanel::Aurora(_))) =>
                {
                    let ChildAddress::Rack {
                        outer_chain, chain, ..
                    } = address
                    else {
                        continue;
                    };
                    commands.push(rack_command(
                        parent.id,
                        outer_chain,
                        RackEdit::EditAuroraWavetable { chain, osc, edit },
                    ));
                }
                Command::EditRhythm { edit, .. }
                    if matches!(self.panel, Some(NativePanel::Rhythm(_))) =>
                {
                    if let ChildAddress::Rack {
                        outer_chain, chain, ..
                    } = address
                    {
                        let edit = RackEdit::EditRhythm { chain, edit };
                        commands.push(rack_command(parent.id, outer_chain, edit));
                    }
                }
                Command::SetTrackSidechain {
                    source,
                    part,
                    tap_pre,
                    ..
                } => {
                    if let ChildAddress::Rack {
                        outer_chain,
                        chain,
                        stage: DeviceKind::Audio,
                        slot,
                    } = address
                    {
                        commands.push(rack_command(
                            parent.id,
                            outer_chain,
                            RackEdit::SetSidechain {
                                chain,
                                slot,
                                source,
                                part,
                                tap_pre,
                            },
                        ));
                    }
                }
                Command::SetDeviceSidechain { device, source } if device == id => {
                    if let ChildAddress::Rack {
                        outer_chain,
                        chain,
                        stage: DeviceKind::Audio,
                        slot,
                    } = address
                    {
                        commands.push(rack_command(
                            parent.id,
                            outer_chain,
                            RackEdit::SetSidechain {
                                chain,
                                slot,
                                source,
                                part: None,
                                tap_pre: None,
                            },
                        ));
                    }
                }
                Command::SetSampleRoot { root: note, .. } => root = Some(note),
                Command::SetSamplerProgram { program: edit, .. } => program = Some(edit),
                _ => {}
            }
        }
        if matches!(self.panel, Some(NativePanel::Sampler(_))) {
            address.write_sampler(parent, root, program, values, commands);
        } else {
            address.write(parent, chain, values, None, commands);
        }
    }
}

impl ChildAddress {
    fn rack_child(self, context: &Context<'_>, page: &Page) -> Option<RackChild> {
        use ndms_racks::grouping::{DRUM_BASE, MIDI_BASE};
        let Self::Rack {
            outer_chain,
            chain,
            stage,
            slot,
        } = self
        else {
            return None;
        };
        let host = match (context.parent.stage, outer_chain) {
            (DeviceKind::Instrument, None) => -1,
            (DeviceKind::Instrument, Some(outer)) => DRUM_BASE - outer as i32,
            (DeviceKind::Audio, _) => context.parent.slot as i32,
            (DeviceKind::Midi, _) => MIDI_BASE - context.parent.slot as i32,
        };
        Some(RackChild {
            track: context.chain.track,
            rack: context.parent.id,
            host,
            chain,
            stage,
            slot,
            value: page.value.clone(),
        })
    }

    /// The rack's row for the sample that its Grain plays, or null for the built-in pad.
    fn grain_sample(self, parent: Card<'_>) -> &Value {
        let Self::Rack {
            outer_chain, chain, ..
        } = self
        else {
            return &Value::Null;
        };
        let host = outer_chain.map_or(-1, |outer| ndms_racks::grouping::DRUM_BASE - outer as i32);
        parent.value["rackGrainSamples"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["deviceIndex"] == host && row["chain"] == chain)
            .unwrap_or(&Value::Null)
    }

    fn in_session(self) -> RackChildAddress {
        match self {
            Self::Rack {
                outer_chain,
                chain,
                stage: kind,
                slot,
            } => RackChildAddress {
                outer_chain,
                chain,
                kind,
                slot,
            },
            Self::Rhythm { voice, index } => RackChildAddress {
                outer_chain: None,
                chain: voice.into(),
                kind: DeviceKind::Audio,
                slot: index.into(),
            },
        }
    }

    fn audition(self, parent: Card<'_>, context: Chain<'_>) -> Audition {
        let Chain { session, track, .. } = context;
        let (drum, chain, stage, slot) = match self {
            Self::Rack {
                outer_chain,
                chain,
                stage,
                slot,
            } => (outer_chain, chain, stage, slot),
            Self::Rhythm { voice, index } => {
                return Audition::rhythm_voice(session, track, voice, index);
            }
        };
        let control = match stage {
            DeviceKind::Audio => {
                let child = HostedEffectAddress { drum, chain, slot };
                return Audition::rack_child(session, track, parent.id, child);
            }
            DeviceKind::Instrument => RackControl::Instrument(chain),
            DeviceKind::Midi => RackControl::Midi { chain, slot },
        };
        let rack = match (drum, parent.stage) {
            (Some(outer), _) => RackAddress::Drum(outer),
            (None, DeviceKind::Instrument) => RackAddress::Instrument,
            (None, DeviceKind::Audio) => RackAddress::Audio(parent.slot),
            (None, DeviceKind::Midi) => RackAddress::Midi(parent.slot),
        };
        Audition::rack_control(session, track, rack, control)
    }

    fn instrument_chain(self, parent: RackKind) -> Option<(Option<usize>, usize)> {
        match self {
            Self::Rack {
                outer_chain,
                chain,
                stage: DeviceKind::Instrument,
                slot: 0,
            } if parent == RackKind::Drum
                || parent == RackKind::Instrument && outer_chain.is_none() =>
            {
                Some((outer_chain, chain))
            }
            _ => None,
        }
    }

    pub(in crate::devices_editor) fn rack_modes(
        self,
        parent: RackKind,
        builtin: i32,
    ) -> &'static [PageMode] {
        let Self::Rack { stage, .. } = self else {
            return &[];
        };
        if matches!(
            (stage, builtin),
            (DeviceKind::Instrument, 4) | (DeviceKind::Audio, CUSTOM_EFFECT)
        ) {
            &[PageMode::Gui]
        } else if has_dedicated_panel(stage, builtin)
            || matches!(
                builtin,
                mosaic::KIND | aurora::KIND | sampler::KIND | rhythm::KIND | twin::KIND
            ) && self.instrument_chain(parent).is_some()
        {
            &[PageMode::Gui, PageMode::Params]
        } else {
            &[PageMode::Params]
        }
    }

    pub(super) fn resolve(self, parent: Card<'_>, context: Chain<'_>) -> Option<Page> {
        let (stage, builtin, location, params, bypass, view, value, panel) = match self {
            Self::Rack {
                outer_chain,
                chain,
                stage,
                slot,
            } => {
                let root = context.session.rack_state(parent.id).ok()?;
                let rack = match outer_chain {
                    Some(outer) => root.chains.get(outer)?.instrument.payload.rack()?,
                    None => &root,
                };
                let part = rack.chains.get(chain)?;
                let (child, len) = match stage {
                    DeviceKind::Midi => (part.midi.get(slot)?, part.midi.len()),
                    DeviceKind::Instrument => (&part.instrument, 1),
                    DeviceKind::Audio => (part.effects.get(slot)?, part.effects.len()),
                };
                if child.kind < 0 || !child.plugin_id.is_empty() {
                    return None;
                }
                let location = match rack.kind {
                    RackKind::Drum => match u8::try_from(part.trigger) {
                        Ok(pitch) if pitch <= 127 => {
                            format!("Drum Rack · Pad {}", crate::editor::note_name(pitch))
                        }
                        _ => format!("Drum Rack · Chain {}", chain + 1),
                    },
                    RackKind::Instrument => format!("Instrument Rack · Chain {}", chain + 1),
                    RackKind::Audio => format!("Audio Effect Rack · Chain {}", chain + 1),
                    RackKind::Midi => format!("MIDI Effect Rack · Chain {}", chain + 1),
                };
                let location = if let Some(outer) = outer_chain {
                    format!("Instrument Rack · Chain {} · {location}", outer + 1)
                } else {
                    location
                };
                let named = if part.name.is_empty() {
                    location
                } else {
                    format!("{location} · {}", part.name)
                };
                let location = if stage == DeviceKind::Instrument {
                    named
                } else {
                    format!(
                        "{named} · {} {}/{len}",
                        controls::stage_name(stage),
                        slot + 1
                    )
                };
                let mut value = json!({"kind": child.kind, "builtinKind": child.kind, "params": child.params, "bypassed": child.bypassed});
                self.project_key(parent, context, &mut value);
                let (params, view) =
                    if stage == DeviceKind::Instrument && child.payload.rack().is_none() {
                        let state = child.payload.bytes().filter(|bytes| !bytes.is_empty());
                        if child.kind == grain::KIND {
                            let address = ndms_project::RackGrainAddress {
                                track: context.session.track_index(context.track)?,
                                drum: outer_chain,
                                chain,
                            };
                            let row = ndms_racks::grain_row(context.session.document(), address);
                            if let Ok(Some(row)) = row {
                                value["sampler"] = row.clone();
                            }
                        }
                        let native = if child.kind == sampler::KIND {
                            if let Some(sample) = &part.sampler {
                                value["sampler"] = sample.editor_settings();
                            }
                            ndms_instruments::sampler_controls(&value["sampler"], state)
                        } else {
                            ndms_instruments::parameter_values(child.kind, state)
                        }
                        .map_err(|err| err.to_string());
                        let view = controls::instrument_view(
                            child.kind,
                            native.as_ref().ok().map(Vec::as_slice),
                        );
                        (parameters(stage, &value, Some(&native)), view)
                    } else if stage == DeviceKind::Midi {
                        let params = crate::devices_editor::racks::child_midi_values(child)
                            .and_then(|values| {
                                value["params"] = json!(values);
                                parameters(stage, &value, None)
                            });
                        (params, None)
                    } else {
                        (
                            crate::devices_editor::racks::child_parameters(child, stage),
                            None,
                        )
                    };
                let bypass = (stage != DeviceKind::Instrument).then(|| {
                    (
                        child.bypassed,
                        (stage, child.kind) == (DeviceKind::Audio, CUSTOM_EFFECT)
                            || params.as_ref().is_ok_and(|values| !values.is_empty()),
                    )
                });
                let panel = if stage == DeviceKind::Audio && child.kind == 20 {
                    child
                        .payload
                        .bytes()
                        .and_then(|bytes| {
                            ndms_effects::ChamberIrPreview::from_state(bytes)
                                .ok()
                                .flatten()
                        })
                        .map(|ir| NativePanel::Chamber(Box::new(ir)))
                } else if stage == DeviceKind::Audio && child.kind == 15 {
                    let saved = child.payload.bytes().filter(|bytes| !bytes.is_empty());
                    saved.map(|bytes| NativePanel::Strata(bytes.into()))
                } else {
                    self.instrument_chain(rack.kind)
                        .and_then(|(outer_chain, chain)| match child.kind {
                            mosaic::KIND => Some(NativePanel::Mosaic(outer_chain, chain)),
                            aurora::KIND => {
                                Some(NativePanel::Aurora(child.payload.bytes()?.to_vec()))
                            }
                            twin::KIND => Some(NativePanel::Twin(
                                child.payload.bytes().unwrap_or_default().to_vec(),
                            )),
                            sampler::KIND => Some(NativePanel::Sampler(sampler::RackSample::new(
                                part.sampler.clone(),
                                &value["sampler"],
                                child.payload.bytes(),
                            ))),
                            rhythm::KIND => ndms_session::RackRhythm::read(child)
                                .ok()
                                .map(NativePanel::Rhythm),
                            _ => None,
                        })
                };
                (
                    stage, child.kind, location, params, bypass, view, value, panel,
                )
            }
            Self::Rhythm { voice, index } => {
                let effects = context.session.rhythm_voice_fx(context.track, voice).ok()?;
                let fx = effects.get(usize::from(index))?;
                let builtin = i32::try_from(fx.kind).ok()?;
                let location = format!(
                    "Nota Rhythm · Voice {} · Effect {}/{}",
                    voice + 1,
                    index + 1,
                    effects.len(),
                );
                let dto = json!({"builtinKind": builtin, "params": fx.parameters, "bypassed": fx.bypassed});
                (
                    DeviceKind::Audio,
                    builtin,
                    location,
                    parameters(DeviceKind::Audio, &dto, None),
                    Some((fx.bypassed, true)),
                    None,
                    dto,
                    None,
                )
            }
        };
        let drum_rack = match self {
            Self::Rack {
                outer_chain: None,
                chain,
                stage: DeviceKind::Instrument,
                ..
            } if builtin == 4 => Some(chain),
            _ => None,
        };
        let custom = match self {
            Self::Rack {
                outer_chain,
                chain,
                stage: DeviceKind::Audio,
                slot,
            } if builtin == CUSTOM_EFFECT => Some((outer_chain, chain, slot)),
            _ => None,
        };
        let name = if drum_rack.is_some() {
            "Drum Rack".into()
        } else if custom.is_some() {
            "Custom Audio Effect".into()
        } else {
            registered_slug(stage, builtin).map(device_name)?
        };
        let generic = view.and_then(|(index, _)| {
            Some(
                params
                    .as_ref()
                    .ok()?
                    .iter()
                    .filter(|param| param.index != index)
                    .cloned()
                    .collect(),
            )
        });
        let display_card = Card {
            id: parent.id,
            stage,
            slot: 0,
            value: &value,
        };
        let view = match self {
            Self::Rack { .. } if stage == DeviceKind::Audio => {
                crate::devices_editor::effect_panel::compact_view(display_card)
            }
            Self::Rack { .. } if stage == DeviceKind::Midi => {
                crate::devices_editor::midi_panel::view(display_card)
            }
            _ => view,
        };
        Some(Page {
            name,
            location,
            stage,
            builtin,
            view,
            bypass,
            drum_rack,
            custom,
            panel,
            params,
            generic,
            value: Arc::new(value),
        })
    }

    pub(super) fn supports_parameter(self, builtin: i32, index: usize) -> bool {
        !matches!(self, Self::Rhythm { .. })
            || u32::try_from(builtin)
                .ok()
                .and_then(ndms_effects::builtin_parameters)
                .and_then(|params| params.get(index))
                .is_some_and(|parameter| {
                    parameter.flags
                        & (ndms_effects::ParameterInfo::DISPLAY_STATE
                            | ndms_effects::ParameterInfo::EDITOR_VIEW)
                        == 0
                })
    }

    pub(super) fn write(
        self,
        parent: Card<'_>,
        context: Chain<'_>,
        values: Vec<(usize, f32)>,
        bypassed: Option<bool>,
        commands: &mut Vec<Command>,
    ) {
        if values.is_empty() && bypassed.is_none() {
            return;
        }
        match self {
            Self::Rack {
                outer_chain,
                chain,
                stage: kind,
                slot,
            } => {
                if !values.is_empty() {
                    commands.push(rack_command(
                        parent.id,
                        outer_chain,
                        RackEdit::SetDeviceParameters {
                            chain,
                            kind,
                            slot,
                            values,
                        },
                    ));
                }
                if let Some(bypassed) = bypassed {
                    commands.push(rack_command(
                        parent.id,
                        outer_chain,
                        RackEdit::SetChildBypass {
                            chain,
                            kind,
                            slot,
                            bypassed,
                        },
                    ));
                }
            }
            Self::Rhythm { voice, index } => {
                commands.push(Command::EditRhythm {
                    track: context.track,
                    edit: RhythmEdit::SetVoiceFx {
                        voice,
                        index,
                        values,
                        bypassed,
                    },
                });
            }
        }
    }

    pub(super) fn write_sampler(
        self,
        parent: Card<'_>,
        root: Option<u8>,
        program: Option<ndms_instruments::SamplerProgram>,
        values: Vec<(usize, f32)>,
        commands: &mut Vec<Command>,
    ) {
        if let Self::Rack {
            outer_chain, chain, ..
        } = self
            && (root.is_some() || program.is_some() || !values.is_empty())
        {
            commands.push(rack_command(
                parent.id,
                outer_chain,
                RackEdit::EditSampler {
                    chain,
                    root,
                    program,
                    values,
                },
            ));
        }
    }

    /// The rack whose saved keys (`nestedSidechains`) this audio child uses.
    fn key_host(self, parent: Card<'_>) -> Option<i32> {
        match self.rack_audio(parent)?.0 {
            ndms_engine::RackAddress::Audio(slot) => i32::try_from(slot).ok(),
            ndms_engine::RackAddress::Instrument => Some(-1),
            ndms_engine::RackAddress::Drum(outer) => {
                Some(ndms_racks::grouping::DRUM_BASE - i32::try_from(outer).ok()?)
            }
            ndms_engine::RackAddress::Midi(_) => None,
        }
    }

    /// Shows the child's saved key under the names that a track insert uses.
    fn project_key(self, parent: Card<'_>, context: Chain<'_>, value: &mut Value) {
        let (Some(host), Some((_, chain, slot))) = (self.key_host(parent), self.rack_audio(parent))
        else {
            return;
        };
        let manifest = context.session.document().manifest();
        let bus = match context.session.track_index(context.track) {
            Some(index) => &manifest["tracks"][index],
            None => &manifest["master"],
        };
        let Some(row) = sidechain::rack_row(bus, host, chain, slot) else {
            return;
        };
        for (from, to) in [
            ("source", "sidechainSource"),
            ("part", "sidechainPart"),
            ("tapPre", "sidechainTapPre"),
            ("gainDb", "sidechainGain"),
        ] {
            value[to] = row[from].clone();
        }
    }

    fn write_key(
        self,
        parent: Card<'_>,
        source: Option<TrackId>,
        (part, tap_pre): (Option<u8>, Option<bool>),
        commands: &mut Vec<Command>,
    ) {
        if let Self::Rack {
            outer_chain,
            chain,
            stage: DeviceKind::Audio,
            slot,
        } = self
        {
            commands.push(rack_command(
                parent.id,
                outer_chain,
                RackEdit::SetSidechain {
                    chain,
                    slot,
                    source,
                    part,
                    tap_pre,
                },
            ));
        }
    }

    fn rack_audio(self, parent: Card<'_>) -> Option<(ndms_engine::RackAddress, usize, usize)> {
        use ndms_engine::RackAddress;
        let Self::Rack {
            outer_chain,
            chain,
            stage: DeviceKind::Audio,
            slot,
        } = self
        else {
            return None;
        };
        let rack = match parent.stage {
            DeviceKind::Audio => RackAddress::Audio(parent.slot),
            DeviceKind::Instrument => {
                outer_chain.map_or(RackAddress::Instrument, RackAddress::Drum)
            }
            DeviceKind::Midi => return None,
        };
        Some((rack, chain, slot))
    }

    fn strata(
        self,
        parent: Card<'_>,
    ) -> Option<(ndms_session::StrataTarget, ndms_engine::RackAddress)> {
        let Self::Rack { outer_chain, .. } = self else {
            return None;
        };
        let (rack, chain, slot) = self.rack_audio(parent)?;
        let target = ndms_session::StrataTarget::Rack {
            rack: parent.id,
            outer_chain,
            chain,
            slot,
        };
        Some((target, rack))
    }

    fn effect_readback<'a>(
        self,
        parent: Card<'_>,
        context: Chain<'_>,
        meters: &'a crate::playback::DeviceMeters,
    ) -> Option<crate::playback::NestedEffect<'a>> {
        let (session, track) = (context.session, context.track);
        if let Self::Rhythm { voice, index } = self {
            return meters.rhythm_effect(session, track, voice, index);
        }
        let (rack, chain, slot) = self.rack_audio(parent)?;
        meters.rack_effect(session, track, rack, chain, slot)
    }

    /// The processor of a MIDI effect in a rack, as `effect_readback` finds an audio insert.
    fn midi_readback<'a>(
        self,
        parent: Card<'_>,
        context: Chain<'_>,
        meters: &'a crate::playback::DeviceMeters,
    ) -> Option<&'a ndms_engine::MidiEffectObserver> {
        use ndms_engine::RackAddress;
        let Self::Rack {
            outer_chain,
            chain,
            stage: DeviceKind::Midi,
            slot,
        } = self
        else {
            return None;
        };
        let rack = match parent.stage {
            DeviceKind::Midi => RackAddress::Midi(parent.slot),
            DeviceKind::Instrument => {
                outer_chain.map_or(RackAddress::Instrument, RackAddress::Drum)
            }
            DeviceKind::Audio => return None,
        };
        let rack = meters.rack(context.session, context.track, rack)?;
        rack.midi(chain, slot)
    }

    fn rack_instrument(self) -> Option<(ndms_engine::RackAddress, usize)> {
        let Self::Rack {
            outer_chain,
            chain,
            stage: DeviceKind::Instrument,
            ..
        } = self
        else {
            return None;
        };
        let address = outer_chain.map_or(
            ndms_engine::RackAddress::Instrument,
            ndms_engine::RackAddress::Drum,
        );
        Some((address, chain))
    }

    pub(super) fn instrument_readback<'a>(
        self,
        context: Chain<'_>,
        meters: &'a crate::playback::DeviceMeters,
    ) -> Option<(&'a ndms_racks::RackReadback, usize)> {
        let (address, chain) = self.rack_instrument()?;
        Some((meters.rack(context.session, context.track, address)?, chain))
    }

    pub(super) fn voice_count(
        self,
        context: Chain<'_>,
        meters: &crate::playback::DeviceMeters,
    ) -> Option<u32> {
        let (address, chain) = self.rack_instrument()?;
        meters.rack_voices(context.session, context.track, address, chain)
    }
}

pub(in crate::devices_editor) fn rack_command(
    rack: DeviceId,
    outer_chain: Option<usize>,
    edit: RackEdit,
) -> Command {
    match outer_chain {
        Some(outer_chain) => Command::EditNestedDrumRack {
            rack,
            outer_chain,
            edit,
        },
        None => Command::EditRack { rack, edit },
    }
}

/// Rack slots have no track device ID. Session identities start at one.
pub(in crate::devices_editor) fn rack_child_device() -> DeviceId {
    serde_json::from_value(json!(0)).expect("unassigned device ID")
}

fn has_dedicated_panel(stage: DeviceKind, builtin: i32) -> bool {
    match stage {
        DeviceKind::Audio => crate::devices_editor::effect_panel::has_panel(builtin),
        DeviceKind::Midi => crate::devices_editor::midi_kind(builtin).is_some(),
        DeviceKind::Instrument => matches!(builtin, 0 | 2 | 6..=11 | 13..=16),
    }
}

pub(in crate::devices_editor) fn rack_child_open_controls(
    ui: &mut Ui,
    name: &str,
    address: ChildAddress,
    modes: &[PageMode],
    dock: Option<super::DockControls>,
) -> Option<ChildOpen> {
    let language = dock.map_or(Language::English, |dock| dock.language);
    ui.horizontal_wrapped(|ui| {
        let mut open = None;
        for &mode in modes {
            let (caption, help) = mode.labels(language);
            let restore = dock.is_some_and(|dock| {
                dock.restore.and_then(|target| target.child) == Some(address)
                    && dock.restore_mode == Some(mode)
            });
            if child_open_button(ui, name, caption, help, restore) {
                open = Some(ChildOpen { address, mode });
            }
        }
        open
    })
    .inner
}

pub(in crate::devices_editor) fn child_pop_out(
    ui: &mut Ui,
    name: &str,
    child: ChildAddress,
    dock: Option<super::DockControls>,
) -> bool {
    let language = dock.map_or(Language::English, |dock| dock.language);
    let restore = dock
        .and_then(|dock| dock.restore)
        .and_then(|target| target.child)
        == Some(child);
    child_open_button(
        ui,
        name,
        language.text("Pop out"),
        super::pop_out_hint(language),
        restore,
    )
}

fn child_open_button(ui: &mut Ui, name: &str, caption: &str, hint: &str, restore: bool) -> bool {
    let response = ui.small_button(caption).on_hover_text(hint);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            response.enabled(),
            format!("{name}: {hint}"),
        )
    });
    if restore && response.enabled() {
        response.request_focus();
        response.scroll_to_me(None);
    }
    response.clicked()
}
