// SPDX-License-Identifier: AGPL-3.0-only
// Reachable children follow AutomationAddress.FromMidiTarget and
// ControllerContextMenu.DeviceOf, Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::Arc;

use eframe::egui::{self, Response, Ui, UiBuilder, UiStackInfo};
use ndms_effects::ParameterInfo;
use ndms_racks::grouping::{DRUM_BASE, MIDI_BASE};
use ndms_session::{
    AutomationLaneKey, AutomationTarget, Command, DeviceId, DeviceKind, ProjectSession, RackEdit,
    TrackId,
};
use serde_json::Value;

use super::{builtin_kind, midi_kind};
use crate::{control_automation, midi_monitor::PageParameter};

const TAG: &str = "rack-child";

/// The rack child that the enclosing widgets edit. Its controls have no device ID of
/// their own, so they find this in the stack of parent views.
#[derive(Clone)]
pub(in crate::devices_editor) struct RackChild {
    pub track: TrackId,
    pub rack: DeviceId,
    /// The saved device index of the rack that holds the chain.
    pub host: i32,
    pub chain: usize,
    pub stage: DeviceKind,
    pub slot: usize,
    pub value: Arc<Value>,
}

impl RackChild {
    pub fn scope<R>(self, ui: &mut Ui, draw: impl FnOnce(&mut Ui) -> R) -> R {
        let info = UiStackInfo::default().with_tag_value(TAG, self);
        ui.scope_builder(UiBuilder::new().ui_stack_info(info), draw)
            .inner
    }

    pub fn current(ui: &Ui) -> Option<&Self> {
        ui.stack()
            .iter()
            .find_map(|view| view.tags().get_downcast(TAG))
    }

    /// The menu and marker of one parameter. Other rack addresses have neither.
    pub fn show(
        &self,
        ui: &Ui,
        response: &Response,
        session: &ProjectSession,
        index: usize,
        entry: Option<egui::Id>,
    ) {
        let page = PageParameter {
            session,
            device: None,
            stage: self.stage,
            node: &self.value,
            index,
        };
        if self.stage == DeviceKind::Instrument {
            if self.host == -1 {
                control_automation::show_page(ui, response, &page);
            }
        } else if let Some(control) = self.control(session, index) {
            control.show_with_page(ui, response, entry, &page);
        }
    }

    pub fn control<'a>(
        &self,
        session: &'a ProjectSession,
        index: usize,
    ) -> Option<control_automation::Control<'a>> {
        let Self {
            rack,
            host,
            chain,
            slot,
            ..
        } = *self;
        let kind = builtin_kind(self.stage, &self.value)?;
        let (key, target, default) = match self.stage {
            DeviceKind::Audio if host >= -1 => {
                let info = ndms_effects::builtin_parameters(u32::try_from(kind).ok()?)?
                    .get(index)
                    .filter(|info| {
                        info.flags & (ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE)
                            == 0
                    })
                    .filter(|_| ndms_effects::builtin_parameter_mappable(&self.value, index))?;
                (
                    crate::custom_devices::rack_effect_key(host.into(), chain, slot, index),
                    AutomationTarget::RackAudio {
                        rack,
                        chain,
                        slot,
                        param: index,
                    },
                    info.default,
                )
            }
            DeviceKind::Midi if host > DRUM_BASE && host <= MIDI_BASE => {
                let kind = midi_kind(kind)?;
                (
                    AutomationLaneKey(4, host.into(), index as i64),
                    AutomationTarget::RackMidi {
                        rack,
                        chain,
                        slot,
                        param: index,
                    },
                    kind.param(index)
                        .filter(|_| kind.automation_parameter_supported(index))?
                        .default,
                )
            }
            _ => return None,
        };
        Some(control_automation::Control {
            session,
            track: (self.track != TrackId::MASTER).then_some(self.track),
            key,
            target,
            reset: Command::EditRack {
                rack,
                edit: RackEdit::SetDeviceParameter {
                    chain,
                    kind: self.stage,
                    slot,
                    index,
                    value: default.into(),
                },
            },
        })
    }
}
