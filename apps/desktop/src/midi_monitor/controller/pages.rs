// SPDX-License-Identifier: AGPL-3.0-only
// Device page edits follow Nota FocusedDevice and DevicePagesStore at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::devices_editor::{automation_parameters, builtin_kind, registered_slug, stage_values};
use crate::midi_monitor::PageParameter;
use ndms_session::{AutomationTarget, DeviceId, DeviceKind};
use serde::{Deserialize, Serialize};
use surface::DeviceKnob;

mod storage;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    params: Vec<Option<String>>,
}

type Layouts = BTreeMap<String, Vec<Page>>;

#[derive(Default, PartialEq, Clone)]
pub(super) struct Layout {
    global: Layouts,
    project: Layouts,
}

#[derive(Default)]
pub(super) struct Store {
    pub layout: Arc<Layout>,
    source: Option<Vec<u8>>,
    pub blocked: bool,
}

#[derive(Clone)]
pub(super) struct Edit {
    key: String,
    pages: Option<Vec<Page>>,
}

fn type_key(kind: DeviceKind, code: i32) -> Option<String> {
    let slug = registered_slug(kind, code)?;
    Some(match kind {
        DeviceKind::Instrument => format!("builtin:inst:{slug}"),
        DeviceKind::Audio => format!(
            "builtin:fx:{}",
            match slug {
                "eq" => "eq-8",
                "dynamic-eq" => "dynamic-eq-8",
                "eq3" => "eq-3",
                "amp" => "valve",
                "auto-pan" => "orbit",
                "auto-gain" => "level",
                _ => slug,
            }
        ),
        DeviceKind::Midi => format!(
            "builtin:midi:{}",
            match slug {
                "arpeggiator" => "arp",
                "note-length" => "length",
                _ => slug,
            }
        ),
    })
}

impl Layout {
    fn get(&self, key: &str) -> Option<&Vec<Page>> {
        self.project.get(key).or_else(|| self.global.get(key))
    }

    fn apply(&mut self, edit: Edit) {
        for store in [&mut self.global, &mut self.project] {
            if let Some(pages) = &edit.pages {
                store.insert(edit.key.clone(), pages.clone());
            } else {
                store.remove(&edit.key);
            }
        }
    }
}

impl Controller {
    pub(in crate::midi_monitor::controller) fn apply_page(&mut self, edit: Edit) {
        Arc::make_mut(&mut self.pages.layout).apply(edit);
        self.profile.reset_pickup();
        self.profile.clear_decoder();
        self.profile_save_pending = true;
    }

    pub(in crate::midi_monitor::controller) fn focus_pages(
        &mut self,
        session: Option<&ProjectSession>,
    ) {
        if self.pages.layout.global.is_empty() && self.pages.layout.project.is_empty() {
            self.page_focus = None;
            return;
        }
        self.page_focus = match self.device_knobs.first() {
            Some(DeviceKnob::Local { device, .. })
                if self.remote_pages.is_none() && self.profile.protocol().is_none() =>
            {
                session
                    .and_then(|s| s.song_midi_device(*device))
                    .and_then(|(_, kind, code)| type_key(kind, code))
                    .map(|key| (*device, key))
            }
            _ => None,
        };
    }

    pub(in crate::midi_monitor::controller) fn page_count(&self, knobs: &[DeviceKnob]) -> usize {
        if let Some(layout) = &self.remote_pages {
            return layout.pages.len();
        }
        self.page_focus
            .as_ref()
            .filter(
                |(id, _)| matches!(knobs.first(),Some(DeviceKnob::Local{device,..}) if id==device),
            )
            .and_then(|(_, key)| self.pages.layout.get(key))
            .map_or_else(|| knobs.len().div_ceil(8), Vec::len)
    }
}

// Keep the hardware index of every slot, including removed and unsupported parameters.
pub(super) fn resolve(
    layout: &Layout,
    focus: Option<&(DeviceId, String)>,
    page: usize,
    knobs: &[DeviceKnob],
) -> Option<Vec<DeviceKnob>> {
    let (id, key) = focus?;
    if !matches!(knobs.first(),Some(DeviceKnob::Local{device,..}) if id==device) {
        return None;
    }
    let pages = layout.get(key)?;
    let selected = pages.get(page).or_else(|| pages.last())?;
    Some(
        selected
            .params
            .iter()
            .map(|slot| {
                slot.as_ref()
                    .and_then(|name| knobs.iter().find(|knob| knob.name() == name))
                    .cloned()
                    .unwrap_or(DeviceKnob::Empty)
            })
            .collect(),
    )
}

pub(super) struct Parameter {
    key: String,
    name: String,
    pages: Vec<Page>,
    page: usize,
    edited: bool,
    focused: bool,
}

/// The device parameter a card control edits, when the control still names that device.
pub(super) fn device_parameter<'a>(
    control: &crate::control_automation::Control<'a>,
) -> Option<PageParameter<'a>> {
    let AutomationTarget::Device { device, param } = control.target else {
        return None;
    };
    let (kind, slot, index) = control.key.device()?;
    let session = control.session;
    let (track, stage, _) = session.song_midi_device(device)?;
    if index != param || kind != stage || session.device_id(track, stage, slot) != Some(device) {
        return None;
    }
    let node = &session.document().manifest()["tracks"][session.track_index(track)?];
    Some(PageParameter {
        session,
        device: Some(device),
        stage,
        node: stage_values(node, stage).get(slot)?,
        index,
    })
}

impl Parameter {
    pub(super) fn new(
        parameter: &PageParameter<'_>,
        layout: &Layout,
        focus: Option<(DeviceId, usize)>,
    ) -> Option<Self> {
        let PageParameter {
            session,
            device,
            stage,
            node,
            index: param,
        } = *parameter;
        // A track without an instrument record plays the default synth.
        let code = builtin_kind(stage, node).or((stage == DeviceKind::Instrument).then_some(0))?;
        let key = type_key(stage, code)?;
        let params: Vec<_> = automation_parameters(session.document(), stage, node)
            .map(|(i, name, _, _)| (i, name))
            .collect();
        let name = params.iter().find(|(i, _)| *i == param)?.1.clone();
        if params.iter().filter(|(_, n)| *n == name).count() != 1 {
            return None;
        }
        let edited = layout.get(&key);
        // The unedited local hardware surface follows the card's control order.
        let pages = edited.cloned().unwrap_or_else(|| {
            params
                .chunks(8)
                .map(|chunk| Page {
                    name: None,
                    params: chunk.iter().map(|(_, n)| Some(n.clone())).collect(),
                })
                .collect()
        });
        let current = focus.filter(|(id, _)| device == Some(*id));
        let page = current.map_or(0, |(_, page)| page.min(pages.len() - 1));
        Some(Self {
            key,
            name,
            pages,
            page,
            edited: edited.is_some(),
            focused: current.is_some(),
        })
    }

    fn place(&self, slot: Option<usize>) -> Edit {
        let mut pages = self.pages.clone();
        for param in pages.iter_mut().flat_map(|p| &mut p.params) {
            if param.as_ref() == Some(&self.name) {
                *param = None;
            }
        }
        if let Some(index) = slot {
            let params = &mut pages[self.page].params;
            params.resize(8, None);
            params[index] = Some(self.name.clone());
        }
        Edit {
            key: self.key.clone(),
            pages: Some(pages),
        }
    }

    pub(super) fn menu(&self, ui: &mut Ui, available: [bool; 8]) -> Option<Edit> {
        let params = &self.pages[self.page].params;
        let mut edit = None;
        let mut bound = false;
        for (index, name) in params.iter().enumerate() {
            if self.focused && available[index] && name.as_ref() == Some(&self.name) {
                ui.label(format!("Knob {}", index + 1));
                bound = true;
            }
        }
        if !bound {
            ui.weak("Not bound");
        } else if ui.button("Unbind").clicked() {
            edit = Some(self.place(None));
        }
        ui.menu_button("Bind to", |ui| {
            for (index, enabled) in available.into_iter().enumerate() {
                let mut label = format!("Knob {}", index + 1);
                if let Some(Some(name)) = params.get(index) {
                    label.push_str(" — ");
                    label.push_str(name);
                }
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    edit = Some(self.place(Some(index)));
                    ui.close();
                }
            }
        });
        if self.edited && ui.button("Reset pages").clicked() {
            edit = Some(Edit {
                key: self.key.clone(),
                pages: None,
            });
        }
        edit
    }
}
