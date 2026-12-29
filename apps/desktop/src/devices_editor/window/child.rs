// SPDX-License-Identifier: AGPL-3.0-only
// Detached chain device controls follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::VecDeque,
    hash::{Hash, Hasher},
    sync::Weak,
};

use eframe::egui::{self, Ui};
use ndms_engine::{RackAddress, RackControl};
use ndms_project::ProjectDocument;
use ndms_racks::{HostedEffectAddress, RackKind};
use ndms_session::{
    Command, DeviceId, DeviceKind, ProjectSession, RackEdit, RhythmEdit, Stamp, TrackId,
};
use serde_json::{Value, json};

use super::{Card, Chain, Target, controls};
use crate::{
    devices_editor::{
        aurora, device_name,
        effect_panel::preview::Audition,
        mosaic,
        parameters::{Parameter, parameter_groups, parameters},
        registered_slug, sampler, sidechain,
    },
    settings::Language,
    theme,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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

impl Hash for ChildAddress {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match *self {
            Self::Rack {
                outer_chain,
                chain,
                stage,
                slot,
            } => {
                (outer_chain, chain, stage as u8, slot).hash(state);
            }
            Self::Rhythm { voice, index } => (voice, index).hash(state),
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::devices_editor) struct ChildOpen {
    pub(in crate::devices_editor) address: ChildAddress,
    pub(in crate::devices_editor) mode: PageMode,
}

type PresetId = Option<&'static str>;

pub(in crate::devices_editor) struct ChildWindow {
    target: Target,
    pub(super) mode: PageMode,
    pub(super) entry_mode: PageMode,
    // Slot indices have no stable child IDs. External routes can move even when the rack blob stays identical.
    states: VecDeque<(Weak<ProjectDocument>, PresetId)>,
    page: Option<(Weak<ProjectDocument>, Page)>,
    pending: Option<(Stamp, Vec<Command>, PresetId)>,
    aurora: aurora::Editor,
}

impl ChildWindow {
    pub(super) fn new(target: Target, session: &ProjectSession, mode: PageMode) -> Self {
        Self {
            target,
            mode,
            entry_mode: mode,
            states: VecDeque::from([(session.document_identity(), None)]),
            page: None,
            pending: None,
            aurora: aurora::Editor::default(),
        }
    }

    pub(super) fn resolve(
        &mut self,
        parent: Card<'_>,
        chain: Chain<'_>,
    ) -> Option<(&Page, PresetId, &mut aurora::Editor)> {
        let (current, preset) = self
            .states
            .iter()
            .find(|(known, _)| std::ptr::eq(known.as_ptr(), chain.session.document()))?;
        if self
            .page
            .as_ref()
            .is_none_or(|(known, _)| !known.ptr_eq(current))
        {
            self.page = Some((current.clone(), self.target.child?.resolve(parent, chain)?));
        }
        Some((&self.page.as_ref()?.1, *preset, &mut self.aurora))
    }

    pub(super) fn expect_edit(&mut self, stamp: Stamp, commands: &[Command], preset: PresetId) {
        if !commands.is_empty() {
            self.pending = Some((stamp, commands.to_vec(), preset));
        }
    }

    pub(super) fn finish_edit(
        &mut self,
        session: &ProjectSession,
        stamp: Stamp,
        commands: &[Command],
    ) {
        let Some((expected, saved, preset)) = &self.pending else {
            return;
        };
        if *expected != stamp || saved.as_slice() != commands {
            return;
        }
        let preset = *preset;
        self.pending = None;
        self.remember_document(session, preset);
    }

    pub(super) fn tracks_document(&self, document: &ProjectDocument) -> bool {
        self.states
            .iter()
            .any(|(known, _)| std::ptr::eq(known.as_ptr(), document))
    }

    pub(super) fn finish_sample_assignment(
        &mut self,
        session: &ProjectSession,
        previous: &Weak<ProjectDocument>,
    ) {
        if let Some((_, preset)) = self.states.iter().find(|(known, _)| known.ptr_eq(previous)) {
            self.remember_document(session, *preset);
        }
    }

    fn remember_document(&mut self, session: &ProjectSession, preset: PresetId) {
        if self.target.resolve(session).is_none() {
            return;
        }
        let current = session.document_identity();
        if let Some((_, old)) = self
            .states
            .iter_mut()
            .find(|(known, _)| known.ptr_eq(&current))
        {
            *old = preset;
        } else {
            self.states.push_front((current, preset));
            self.states.truncate(256);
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
    Mosaic(Option<usize>, usize),
    Aurora(Vec<u8>),
    Sampler(sampler::RackSample),
}

pub(super) struct Context<'a> {
    pub(super) effect_request: &'a mut Option<crate::devices_editor::EffectTarget>,
    pub(super) address: ChildAddress,
    pub(super) chain: Chain<'a>,
    pub(super) parent: Card<'a>,
    pub(super) meters: Option<&'a crate::playback::DeviceMeters>,
}

pub(super) struct Editors<'a> {
    pub(super) aurora: &'a mut aurora::Editor,
    pub(super) sampler: &'a mut sampler::Editor,
    pub(super) mosaic: &'a mut mosaic::Editor,
}

pub(super) struct Page {
    pub(super) name: String,
    pub(super) location: String,
    pub(super) stage: DeviceKind,
    pub(super) builtin: i32,
    pub(super) view: Option<(usize, bool)>,
    pub(super) bypass: Option<(bool, bool)>,
    pub(super) drum_rack: Option<usize>,
    panel: Option<NativePanel>,
    params: Result<Vec<Parameter>, String>,
    generic: Option<Vec<Parameter>>,
    value: Value,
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
        if self.bypass.is_some_and(|(bypassed, _)| bypassed) {
            ui.label(theme::secondary("Bypassed"));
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
                    parameter_groups(ui, params, None, Some(audition), |index, value| {
                        let values = vec![(index, value as f32)];
                        if matches!(self.panel, Some(NativePanel::Sampler(_))) {
                            address.write_sampler(parent, None, None, values, commands);
                        } else {
                            address.write(parent, chain, values, None, commands);
                        }
                    });
                    if params.is_empty() {
                        ui.label(theme::secondary("No editable parameters."));
                    }
                });
            }
            Err(error) => {
                ui.label(egui::RichText::new(error).color(theme::WARNING));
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
            bass, consort, effect_panel, envelope, keys, midi_kind, midi_panel, operator, pendulum,
            pentad, physical, synth, volt,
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
                    None => effect_panel::View::Child(audition),
                };
                let live = meters
                    .filter(|_| parent.value["bypassed"] != true)
                    .and_then(|m| {
                        let (rack, index, slot) = address.rack_audio(parent)?;
                        m.rack_effect(chain.session, chain.track, rack, index, slot)
                    });
                let request = effect_panel::show(
                    ui,
                    card,
                    chain.session,
                    params,
                    &mut edits,
                    live.map(|(rate, observer, _)| (rate, observer)),
                    Some(view),
                );
                if let (Some(destination), Some(effect_panel::Request::LoadIr(path))) =
                    (destination, &request)
                {
                    *effect_request = Some(crate::devices_editor::EffectTarget {
                        stamp: chain.session.stamp(),
                        track: chain.track,
                        device: parent.id,
                        slot: parent.slot,
                        request: effect_panel::Request::LoadRackIr(destination, path.clone()),
                    });
                }
                if let Some(effect_panel::Request::DeviceAction(action)) = request
                    && let Some((_, _, Some(actions))) = live
                    && (self.builtin != 4 || action.id == 1)
                {
                    if !actions.enqueue(action.id as i32, action.index, action.value) {
                        ui.label(
                            egui::RichText::new(if self.builtin == 4 {
                                "Meter reset queue full"
                            } else {
                                "Device action queue full"
                            })
                            .color(theme::color(theme::WARNING)),
                        );
                    } else if self.builtin == 4
                        && card.value["params"][0].as_f64().unwrap_or_default() != 0.0
                    {
                        edits.push(Command::SetDeviceParameter {
                            device: id,
                            index: 0,
                            value: 0.0,
                        });
                    }
                }
            }
            DeviceKind::Midi => {
                if let Some(kind) = midi_kind(self.builtin) {
                    midi_panel::show(ui, card, chain, kind, None, (true, None), &mut edits);
                }
            }
            DeviceKind::Instrument => {
                // Use one scope read per card. Reading a second time would consume the peak latch.
                let mut values = [0.; ndms_instruments::GRAIN_SCOPE_VALUES];
                let count = rack.map_or(0, |(rack, i)| rack.instrument_scope(i, &mut values));
                let scope = &values[..count];
                match self.builtin {
                    0 => synth::show(ui, card, chain, params, &mut edits, None, false),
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
                                    lfo: rack.and_then(|(rack, chain)| rack.sampler_lfo(chain)),
                                    position: rack
                                        .and_then(|(rack, chain)| rack.sampler_position(chain)),
                                    destination: &destination,
                                },
                            );
                        }
                    }
                    physical::KIND => {
                        physical::show(ui, card, chain, params, &mut edits, (scope, 0.));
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
                                    rack.and_then(|(rack, i)| rack.pitch_wheel(i))
                                        .map(volt::wheel::Route::Rack),
                                ),
                            );
                        }
                    }
                    volt::KIND => {
                        let live = volt::Live {
                            scope,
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
                            spectrum: None,
                            pitch_wheel: rack
                                .and_then(|(rack, i)| rack.pitch_wheel(i))
                                .map(volt::wheel::Route::Rack),
                        };
                        bass::show(ui, card, chain, params, &mut edits, live);
                    }
                    8 => pendulum::show(ui, card, chain, params, &mut edits, None, None),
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
                                actions: rack.and_then(|(rack, i)| rack.instrument_actions(i)),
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
                                spectrum: None,
                                pitch_wheel: rack
                                    .and_then(|(rack, i)| rack.pitch_wheel(i))
                                    .map(volt::wheel::Route::Rack),
                            },
                        );
                    }
                    consort::KIND => {
                        consort::show(ui, card, chain, params, &mut edits, scope, None);
                    }
                    keys::KIND => {
                        keys::show(ui, card, chain, params, &mut edits, scope);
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
                if matches!(self.builtin, 13 | mosaic::KIND | 18) {
                    envelope::show(ui, card, chain, params, &mut edits, scope);
                }
            }
        });
        let audition = address.audition(parent, chain);
        for (index, value, released) in crate::record::parameters::take_touches_of(ui.ctx(), id) {
            audition.number_touch(ui.ctx(), index, value, released);
        }
        let mut values: Vec<(usize, f32)> = Vec::new();
        let mut root = None;
        let mut program = None;
        for edit in edits {
            match edit {
                Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                } if device == id && address.supports_parameter(self.builtin, index) => {
                    if let Some(existing) = values.iter_mut().find(|entry| entry.0 == index) {
                        existing.1 = value as f32;
                    } else {
                        values.push((index, value as f32));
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
        if stage == DeviceKind::Instrument && builtin == 4 {
            &[PageMode::Gui]
        } else if has_dedicated_panel(stage, builtin)
            || matches!(builtin, mosaic::KIND | aurora::KIND | sampler::KIND)
                && self.instrument_chain(parent).is_some()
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
                        params.as_ref().is_ok_and(|values| !values.is_empty()),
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
                } else {
                    self.instrument_chain(rack.kind)
                        .and_then(|(outer_chain, chain)| match child.kind {
                            mosaic::KIND => Some(NativePanel::Mosaic(outer_chain, chain)),
                            aurora::KIND => {
                                Some(NativePanel::Aurora(child.payload.bytes()?.to_vec()))
                            }
                            sampler::KIND => Some(NativePanel::Sampler(sampler::RackSample::new(
                                part.sampler.clone(),
                                &value["sampler"],
                                child.payload.bytes(),
                            ))),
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
        let name = if drum_rack.is_some() {
            "Drum Rack".into()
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
            panel,
            params,
            generic,
            value,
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
        DeviceKind::Instrument => matches!(builtin, 0 | 2 | 6 | 7 | 8 | 9 | 13 | 14 | 15 | 16 | 18),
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
