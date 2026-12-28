// SPDX-License-Identifier: AGPL-3.0-only
// Detached chain device controls follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::VecDeque,
    hash::{Hash, Hasher},
    sync::Weak,
};

use eframe::egui::{self, Ui};
use ndms_project::ProjectDocument;
use ndms_racks::RackKind;
use ndms_session::{Command, DeviceKind, ProjectSession, RackEdit, RhythmEdit, Stamp};
use serde_json::json;

use super::{Card, Chain, Target, controls};
use crate::{
    devices_editor::{
        device_name,
        parameters::{Parameter, parameter_groups, parameters},
        registered_slug,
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

type PresetId = Option<&'static str>;

pub(in crate::devices_editor) struct ChildWindow {
    target: Target,
    // Slot indices have no stable child IDs. External routes can move even when the rack blob stays identical.
    states: VecDeque<(Weak<ProjectDocument>, PresetId)>,
    page: Option<(Weak<ProjectDocument>, Page)>,
    pending: Option<(Stamp, Vec<Command>, PresetId)>,
}

impl ChildWindow {
    pub(super) fn new(target: Target, session: &ProjectSession) -> Self {
        Self {
            target,
            states: VecDeque::from([(session.document_identity(), None)]),
            page: None,
            pending: None,
        }
    }

    pub(super) fn resolve(
        &mut self,
        parent: Card<'_>,
        chain: Chain<'_>,
    ) -> Option<(&Page, PresetId)> {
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
        Some((&self.page.as_ref()?.1, *preset))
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

pub(super) struct Page {
    pub(super) name: String,
    pub(super) location: String,
    pub(super) stage: DeviceKind,
    pub(super) builtin: i32,
    pub(super) view: Option<(usize, bool)>,
    pub(super) bypass: Option<(bool, bool)>,
    pub(super) drum_rack: Option<usize>,
    params: Result<Vec<Parameter>, String>,
}

impl Page {
    pub(super) fn show(
        &self,
        ui: &mut Ui,
        address: ChildAddress,
        chain: Chain<'_>,
        parent: Card<'_>,
        commands: &mut Vec<Command>,
    ) {
        if self.bypass.is_some_and(|(bypassed, _)| bypassed) {
            ui.label(theme::secondary("Bypassed"));
        }
        match &self.params {
            Ok(params) => ui.push_id(chain.session.stamp().revision, |ui| {
                parameter_groups(ui, params, None, |index, value| {
                    address.write(parent, chain, vec![(index, value as f32)], None, commands);
                });
                if params.is_empty() {
                    ui.label(theme::secondary("No editable parameters."));
                }
            }),
            Err(error) => ui.scope(|ui| {
                ui.label(egui::RichText::new(error).color(theme::WARNING));
            }),
        };
    }
}

impl ChildAddress {
    fn resolve(self, parent: Card<'_>, context: Chain<'_>) -> Option<Page> {
        let (stage, builtin, location, params, bypass, view) = match self {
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
                let (params, view) = if stage == DeviceKind::Instrument
                    && child.payload.rack().is_none()
                {
                    let native = ndms_instruments::parameter_values(
                        child.kind,
                        child.payload.bytes().filter(|bytes| !bytes.is_empty()),
                    )
                    .map_err(|err| err.to_string());
                    let view = controls::instrument_view(
                        child.kind,
                        native.as_ref().ok().map(Vec::as_slice),
                    );
                    let dto = json!({"kind": child.kind});
                    let mut params = parameters(stage, &dto, Some(&native));
                    if let Ok(params) = &mut params {
                        params.retain(|param| view.is_none_or(|(index, _)| param.index != index));
                    }
                    (params, view)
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
                (stage, child.kind, location, params, bypass, view)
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
                let dto = json!({"builtinKind": builtin, "params": fx.parameters});
                (
                    DeviceKind::Audio,
                    builtin,
                    location,
                    parameters(DeviceKind::Audio, &dto, None),
                    Some((fx.bypassed, true)),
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
        Some(Page {
            name,
            location,
            stage,
            builtin,
            view,
            bypass,
            drum_rack,
            params,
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
        match self {
            Self::Rack {
                outer_chain,
                chain,
                stage: kind,
                slot,
            } => {
                let push = |commands: &mut Vec<Command>, edit| {
                    commands.push(match outer_chain {
                        Some(outer_chain) => Command::EditNestedDrumRack {
                            rack: parent.id,
                            outer_chain,
                            edit,
                        },
                        None => Command::EditRack {
                            rack: parent.id,
                            edit,
                        },
                    });
                };
                if !values.is_empty() {
                    push(
                        commands,
                        RackEdit::SetDeviceParameters {
                            chain,
                            kind,
                            slot,
                            values,
                        },
                    );
                }
                if let Some(bypassed) = bypassed {
                    push(
                        commands,
                        RackEdit::SetChildBypass {
                            chain,
                            kind,
                            slot,
                            bypassed,
                        },
                    );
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

    pub(super) fn voice_count(
        self,
        context: Chain<'_>,
        meters: &crate::playback::DeviceMeters,
    ) -> Option<u32> {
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
        meters.rack_voices(context.session, context.track, address, chain)
    }
}

pub(in crate::devices_editor) fn child_pop_out(
    ui: &mut Ui,
    name: &str,
    child: ChildAddress,
    dock: Option<super::DockControls>,
) -> bool {
    let language = dock.map_or(Language::English, |dock| dock.language);
    let hint = super::pop_out_hint(language);
    let response = ui
        .small_button(language.text("Pop out"))
        .on_hover_text(hint);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            response.enabled(),
            format!("{name}: {hint}"),
        )
    });
    if dock
        .and_then(|dock| dock.restore)
        .and_then(|target| target.child)
        == Some(child)
    {
        response.request_focus();
        response.scroll_to_me(None);
    }
    response.clicked()
}
