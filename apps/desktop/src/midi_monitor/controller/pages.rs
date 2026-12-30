// SPDX-License-Identifier: AGPL-3.0-only
// Device page edits follow Nota FocusedDevice and DevicePagesStore at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::devices_editor::{
    RackChild, builtin_kind, registered_slug, stage_values, surface_parameters,
};
use crate::midi_monitor::PageParameter;
use ndms_session::{AutomationTarget, DeviceId, DeviceKind};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use surface::DeviceKnob;

pub(crate) mod editor;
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

/// The device under the knobs.
#[derive(PartialEq)]
pub(super) struct Focus {
    device: DeviceId,
    child: Option<RackChild>,
    key: String,
}

impl Focus {
    fn of(session: &ProjectSession, knobs: &[DeviceKnob]) -> Option<Self> {
        let knob = knobs.first()?;
        let device = knob.device()?;
        let (child, key) = match knob {
            DeviceKnob::Child { child, code, .. } => (Some(*child), type_key(child.stage, *code)),
            DeviceKnob::Hosted { address, .. } => {
                (None, Some(format!("{PLUGIN}{}", address.device.plugin)))
            }
            _ => (None, device_key(session, device)),
        };
        Some(Self {
            device,
            child,
            key: key.unwrap_or_default(),
        })
    }

    fn holds(&self, knob: &DeviceKnob) -> bool {
        let child = match knob {
            DeviceKnob::Child { child, .. } => Some(*child),
            _ => None,
        };
        knob.device() == Some(self.device) && child == self.child
    }
}

/// The pages that the musician arranged, for a phone to follow.
#[derive(Clone, Default)]
pub(crate) struct EditedPages(Arc<Layout>);

impl PartialEq for EditedPages {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl EditedPages {
    #[cfg(test)]
    pub(crate) fn from_types(types: serde_json::Value) -> Self {
        Self(Arc::new(Layout {
            project: serde_json::from_value(types).unwrap(),
            ..Layout::default()
        }))
    }

    /// The pages of this type of device, if it has any of its own.
    pub(crate) fn of(
        &self,
        session: &ProjectSession,
        device: DeviceId,
        params: &[(usize, String)],
    ) -> Option<Vec<crate::midi_monitor::EditedPage>> {
        let key = device_key(session, device)?;
        let pages = self.0.edited(&key).filter(|pages| !pages.is_empty())?;
        let on = |slot: &Option<String>| {
            let params = params.iter().map(|(index, name)| (*index, name.as_str()));
            find(&key, slot.as_ref()?, params)
        };
        let pages = pages.iter();
        let pages = pages.map(|page| (page.name.clone(), page.params.iter().map(on).collect()));
        Some(pages.collect())
    }
}

/// One page as a musician sees it.
pub(in crate::midi_monitor) struct FocusedPage<'a> {
    pub index: usize,
    pub count: usize,
    pub name: String,
    pub knobs: Cow<'a, [DeviceKnob]>,
    pub type_key: String,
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
    match (kind, code) {
        (DeviceKind::Instrument, 3 | 4) => return Some("rack:inst".into()),
        (DeviceKind::Audio, 5) => return Some("rack:audio".into()),
        (DeviceKind::Midi, 6) => return Some("rack:midi".into()),
        _ => {}
    }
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

/// The type whose pages a device shows.
fn device_key(session: &ProjectSession, device: DeviceId) -> Option<String> {
    if let Some((_, kind, code)) = session.song_midi_device(device) {
        return type_key(kind, code);
    }
    let plugin = session.plugin_id(device).ok()??;
    Some(format!("{PLUGIN}{plugin}"))
}

/// Nota's pages for each built-in device, with the controls to play first on the first page.
static SHIPPED: LazyLock<Layouts> = LazyLock::new(|| {
    let source = include_str!("../../connections/remote/device_pages.json");
    let mut file: serde_json::Value = serde_json::from_str(source).expect("bundled pages");
    let mut types: Layouts = serde_json::from_value(file["types"].take()).expect("bundled pages");
    for (key, pages) in &mut types {
        if key.starts_with(INSTRUMENT) {
            for id in pages.iter_mut().flat_map(|page| &mut page.params).flatten() {
                id.insert_str(0, ID);
            }
        }
    }
    types
});

const INSTRUMENT: &str = "builtin:inst:";
const PLUGIN: &str = "plugin:";
/// The displayed names of an instrument or a plug-in can repeat and change with its settings.
/// Its ids do not.
const ID: &str = "id:";
/// A rack's macro by its number, whatever the musician calls it.
const MACRO: &str = "macro:";

fn ids(key: &str) -> &'static [ndms_instruments::Parameter] {
    let slug = key.strip_prefix(INSTRUMENT);
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| Some(entry.slug) == slug)
        .map_or(&[], |entry| entry.parameters)
}

/// The effects' own parameter names, which pages share with Nota. A card may show another label.
static EFFECTS: LazyLock<BTreeMap<String, &'static [ndms_effects::ParameterInfo]>> =
    LazyLock::new(|| {
        (0..)
            .map_while(|kind| Some((kind, ndms_effects::builtin_parameters(kind)?)))
            .filter_map(|(kind, own)| Some((type_key(DeviceKind::Audio, kind as i32)?, own)))
            .collect()
    });

fn own_name<'a>(key: &str, index: usize, label: &'a str) -> &'a str {
    let own = EFFECTS.get(key).and_then(|own| own.get(index));
    own.map_or(label, |parameter| parameter.name)
}

/// How a page names the parameter at `index`.
fn reference(key: &str, index: usize, name: &str) -> String {
    if key.starts_with("rack:") {
        return format!("{MACRO}{}", index + 1);
    }
    if key.starts_with(PLUGIN) {
        return format!("{ID}{index}");
    }
    ids(key).get(index).map_or_else(
        || own_name(key, index, name).to_owned(),
        |entry| format!("{ID}{}", entry.id),
    )
}

/// The parameter that a page names.
fn find<'a>(
    key: &str,
    reference: &str,
    mut params: impl Iterator<Item = (usize, &'a str)>,
) -> Option<usize> {
    let index = if let Some(id) = reference.strip_prefix(ID) {
        Some(if key.starts_with(PLUGIN) {
            id.parse().ok()?
        } else {
            ids(key).iter().position(|entry| entry.id == id)?
        })
    } else if let Some(number) = reference.strip_prefix(MACRO) {
        Some(number.parse::<usize>().ok()?.checked_sub(1)?)
    } else {
        None
    };
    if let Some(index) = index {
        return params.any(|(known, _)| known == index).then_some(index);
    }
    params
        .find(|&(index, label)| {
            // Pages edited here before used the label.
            [own_name(key, index, label), label]
                .iter()
                .any(|name| name.eq_ignore_ascii_case(reference))
        })
        .map(|(index, _)| index)
}

impl Layout {
    fn edited(&self, key: &str) -> Option<&Vec<Page>> {
        self.project.get(key).or_else(|| self.global.get(key))
    }

    fn get(&self, key: &str) -> Option<&Vec<Page>> {
        self.edited(key).or_else(|| SHIPPED.get(key))
    }

    /// The pages to edit. A type without pages of its own follows its parameter order.
    fn pages(&self, key: &str, params: &[(usize, String)]) -> Vec<Page> {
        self.get(key).cloned().unwrap_or_else(|| {
            params
                .chunks(8)
                .map(|chunk| Page {
                    name: None,
                    params: chunk
                        .iter()
                        .map(|(index, name)| Some(reference(key, *index, name)))
                        .collect(),
                })
                .collect()
        })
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
    pub(in crate::midi_monitor) fn edited_pages(&self) -> EditedPages {
        EditedPages(self.pages.layout.clone())
    }

    pub(in crate::midi_monitor::controller) fn apply_page(&mut self, edit: Edit) {
        Arc::make_mut(&mut self.pages.layout).apply(edit);
        self.profile.reset_pickup();
        self.profile.clear_decoder();
        self.profile_save_pending = true;
    }

    /// Every controller walks the pages that the main one reads and saves.
    pub(in crate::midi_monitor) fn share_pages(&mut self, main: &Self) {
        if !Arc::ptr_eq(&self.pages.layout, &main.pages.layout) {
            self.pages.layout = main.pages.layout.clone();
            self.profile.reset_pickup();
            self.profile.clear_decoder();
        }
    }

    /// Follow the device under the knobs. Another device starts on its first page.
    pub(in crate::midi_monitor::controller) fn focus_pages(
        &mut self,
        session: Option<&ProjectSession>,
    ) {
        if !self.needs_device_knobs() {
            return;
        }
        let focus = session.and_then(|session| Focus::of(session, &self.device_knobs));
        let moved = self.page_focus != focus;
        self.page_focus = focus;
        if self.remote_pages.is_some() {
            return;
        }
        let last = self.page_count(&self.device_knobs).saturating_sub(1);
        let page = if moved {
            0
        } else {
            self.profile.surface_page.min(last)
        };
        if page != self.profile.surface_page {
            self.profile.surface_page = page;
            self.profile.reset_pickup();
        }
    }

    fn focused_pages(&self, knobs: &[DeviceKnob]) -> Option<&Vec<Page>> {
        let focus = self.page_focus.as_ref()?;
        let same = focus.holds(knobs.first()?);
        same.then(|| self.pages.layout.get(&focus.key))?
    }

    /// The page under the knobs, for a device that may have moved since the last poll.
    pub(in crate::midi_monitor) fn page_at<'a>(
        &self,
        session: &ProjectSession,
        knobs: &'a [DeviceKnob],
    ) -> FocusedPage<'a> {
        let focus = Focus::of(session, knobs);
        let same = focus == self.page_focus;
        let remote = self.remote_pages.as_deref().filter(|_| same);
        let pages = focus
            .as_ref()
            .filter(|_| remote.is_none())
            .and_then(|focus| self.pages.layout.get(&focus.key));
        let count = remote.map_or_else(
            || pages.map_or_else(|| knobs.len().div_ceil(8), Vec::len),
            |layout| layout.pages.len(),
        );
        let index = if same && self.needs_device_knobs() {
            self.profile.surface_page.min(count.saturating_sub(1))
        } else {
            0
        };
        let name = pages.and_then(|pages| pages.get(index)?.name.clone());
        FocusedPage {
            index,
            count,
            name: name.unwrap_or_default(),
            knobs: resolve(&self.pages.layout, focus.as_ref(), index, knobs, remote),
            type_key: focus.map(|focus| focus.key).unwrap_or_default(),
        }
    }

    pub(in crate::midi_monitor) fn page_count(&self, knobs: &[DeviceKnob]) -> usize {
        if let Some(layout) = &self.remote_pages {
            return layout.pages.len();
        }
        self.focused_pages(knobs)
            .map_or_else(|| knobs.len().div_ceil(8), Vec::len)
    }

    pub(in crate::midi_monitor) fn page_name(&self, knobs: &[DeviceKnob], page: usize) -> &str {
        self.focused_pages(knobs)
            .filter(|_| self.remote_pages.is_none())
            .and_then(|pages| pages.get(page)?.name.as_deref())
            .unwrap_or_default()
    }
}

/// The eight knobs of a page. A slot keeps its hardware knob when its parameter is missing.
pub(super) fn resolve<'a>(
    layout: &Layout,
    focus: Option<&Focus>,
    page: usize,
    knobs: &'a [DeviceKnob],
    remote: Option<&RemotePages>,
) -> Cow<'a, [DeviceKnob]> {
    let pages = focus
        .filter(|focus| remote.is_none() && knobs.first().is_some_and(|knob| focus.holds(knob)))
        .and_then(|focus| Some((&focus.key, layout.get(&focus.key)?)));
    let Some((key, pages)) = pages else {
        return knob_page(page, knobs, remote);
    };
    let slots = pages.get(page).or(pages.last());
    let slots = slots.map_or(&[][..], |page| &page.params);
    let control = |slot: &Option<String>| {
        let params = knobs.iter().filter_map(DeviceKnob::parameter);
        let index = find(key, slot.as_ref()?, params)?;
        let mut knobs = knobs.iter();
        knobs.find(|knob| knob.parameter().is_some_and(|(known, _)| known == index))
    };
    slots
        .iter()
        .map(|slot| control(slot).cloned().unwrap_or(DeviceKnob::Empty))
        .collect()
}

pub(super) struct Parameter {
    key: String,
    index: usize,
    params: Vec<(usize, String)>,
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
        let params = surface_parameters(session.document(), stage, node);
        let name = &params.iter().find(|(i, _)| *i == param)?.1;
        let repeated = params.iter().filter(|(_, n)| n == name).count() != 1;
        if repeated && ids(&key).is_empty() {
            return None;
        }
        let pages = layout.pages(&key, &params);
        let current = focus.filter(|(id, _)| device == Some(*id));
        let page = current.map_or(0, |(_, page)| page.min(pages.len() - 1));
        Some(Self {
            edited: layout.edited(&key).is_some(),
            key,
            index: param,
            params,
            pages,
            page,
            focused: current.is_some(),
        })
    }

    fn on(&self, slot: &Option<String>) -> Option<&(usize, String)> {
        let params = self
            .params
            .iter()
            .map(|(index, name)| (*index, name.as_str()));
        let index = find(&self.key, slot.as_ref()?, params)?;
        self.params.iter().find(|(known, _)| *known == index)
    }

    fn holds(&self, slot: &Option<String>) -> bool {
        self.on(slot).is_some_and(|(index, _)| *index == self.index)
    }

    fn place(&self, slot: Option<usize>) -> Edit {
        let mut pages = self.pages.clone();
        for param in pages.iter_mut().flat_map(|p| &mut p.params) {
            if self.holds(param) {
                *param = None;
            }
        }
        if let Some(index) = slot {
            let params = &mut pages[self.page].params;
            params.resize(8, None);
            let mut known = self.params.iter();
            params[index] = known
                .find(|(known, _)| *known == self.index)
                .map(|(index, name)| reference(&self.key, *index, name));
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
            if self.focused && available[index] && self.holds(name) {
                ui.label(crate::settings::loc_format(
                    "Knob {0}",
                    &[&(index + 1).to_string()],
                ));
                bound = true;
            }
        }
        if !bound {
            ui.weak(crate::settings::loc("Not bound"));
        } else if ui.button(crate::settings::loc("Unbind")).clicked() {
            edit = Some(self.place(None));
        }
        ui.menu_button(crate::settings::loc("Bind to"), |ui| {
            for (index, enabled) in available.into_iter().enumerate() {
                let mut label =
                    crate::settings::loc_format("Knob {0}", &[&(index + 1).to_string()]);
                if let Some((_, name)) = params.get(index).and_then(|slot| self.on(slot)) {
                    label.push_str(" — ");
                    label.push_str(name);
                }
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    edit = Some(self.place(Some(index)));
                    ui.close();
                }
            }
        });
        if self.edited && ui.button(crate::settings::loc("Reset pages")).clicked() {
            edit = Some(Edit {
                key: self.key.clone(),
                pages: None,
            });
        }
        edit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices_editor::DeviceEditor;
    use serde_json::json;

    /// A project whose only track holds the device under test.
    fn device(kind: DeviceKind, code: i32) -> ProjectSession {
        let (list, field) = match kind {
            DeviceKind::Instrument => ("instrument", "kind"),
            DeviceKind::Audio => ("devices", "builtinKind"),
            DeviceKind::Midi => ("midiEffects", "kind"),
        };
        let mut node = json!({});
        node[field] = code.into();
        let mut track = json!({"type":1, "name":"One"});
        track[list] = if kind == DeviceKind::Instrument {
            node
        } else {
            json!([node])
        };
        let manifest = json!({"formatVersion":39, "tracks":[track]});
        let document = ndms_project::ProjectDocument::new();
        ProjectSession::new(document.with_manifest(manifest).unwrap())
    }

    fn knobs(session: &ProjectSession) -> Vec<DeviceKnob> {
        let track = session.track_id(0).unwrap();
        DeviceEditor::default().hardware_knobs(session, track, None)
    }

    #[test]
    fn f1055_every_shipped_page_finds_its_parameters_on_a_new_device() {
        let mut checked = std::collections::BTreeSet::new();
        let mut missing = Vec::new();
        for kind in [DeviceKind::Instrument, DeviceKind::Audio, DeviceKind::Midi] {
            for code in 0..64 {
                let Some(key) = type_key(kind, code) else {
                    continue;
                };
                let Some(pages) = SHIPPED.get(&key) else {
                    continue;
                };
                let knobs = knobs(&device(kind, code));
                for slot in pages.iter().flat_map(|page| &page.params).flatten() {
                    if find(&key, slot, knobs.iter().filter_map(DeviceKnob::parameter)).is_none() {
                        missing.push(format!("{key} {slot}"));
                    }
                }
                checked.insert(key);
            }
        }
        assert!(missing.is_empty(), "{missing:#?}");
        // An External MIDI instrument has a page and no parameters.
        let named = |pages: &[Page]| {
            pages
                .iter()
                .any(|page| page.params.iter().any(Option::is_some))
        };
        let mut left = SHIPPED.iter().filter(|(key, _)| !checked.contains(*key));
        assert!(left.all(|(_, pages)| !named(pages)));
    }

    #[test]
    fn f1055_a_page_names_an_effects_parameter_as_nota_does() {
        let key = type_key(DeviceKind::Audio, 15).unwrap();
        let knobs = knobs(&device(DeviceKind::Audio, 15));
        let params = || knobs.iter().filter_map(DeviceKnob::parameter);
        let (index, label) = params().find(|(_, name)| *name == "Input gain").unwrap();
        assert_eq!(reference(&key, index, label), "InputGain");
        for name in ["InputGain", "Input gain"] {
            assert_eq!(find(&key, name, params()), Some(index), "{name}");
        }
    }

    #[test]
    fn f1055_knobs_turn_a_racks_macros_by_number_with_undo() {
        use crate::midi_monitor::profiles::Catalog;
        use ndms_session::{Command, RackEdit};
        let mut session = device(DeviceKind::Audio, 5);
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let rename = Command::EditRack {
            rack,
            edit: RackEdit::SetMacro {
                index: 1,
                value: None,
                name: Some("Air".into()),
            },
        };
        session.apply_manual(session.stamp(), &[rename]).unwrap();
        let before = session.rack_state(rack).unwrap();
        let mut c = Controller::default();
        c.preferences.source = Some(Port {
            id: 1,
            name: "MiniLab 3 MIDI".into(),
        });
        c.rematch_profile(&Catalog::default());
        c.set_device_knobs(knobs(&session));
        c.focus_pages(Some(&session));
        let page = c.device_knob_page(&c.device_knobs);
        assert_eq!((page.len(), page[1].name()), (8, "Air"));
        assert_eq!(c.page_name(&c.device_knobs, 0), "Macros");
        let mut edits = Edits::default();
        page[1].move_absolute(0.75, &mut edits);
        session
            .apply_manual(session.stamp(), &edits.commands_for(Some(&session)))
            .unwrap();
        let after = session.rack_state(rack).unwrap();
        assert_eq!(
            (after.macro_values[1], &*after.macro_names[1]),
            (0.75, "Air")
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), after);
    }

    #[test]
    fn f1055_a_plugin_keeps_pages_by_parameter_id_and_a_missing_one_stays_until_replaced() {
        let plugin = ndms_plugins::PluginId::Vst3([42; 16]);
        let manifest = json!({"formatVersion":39, "tracks":[{"type":1, "name":"One",
            "devices":[{"pluginId":plugin, "builtinKind":-1}]}]});
        let document = ndms_project::ProjectDocument::new();
        let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let device = hosted::Device {
            generation: session.stamp().generation,
            track,
            id: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
            plugin,
        };
        // Two parameters share a name, and the plug-in chose ids that are not positions.
        let named = [("Level", 700), ("Mix", 30), ("Level", 0xf000_0013)];
        let knobs = named.map(|(name, parameter)| DeviceKnob::Hosted {
            address: hosted::Address { device, parameter },
            name: name.into(),
            value: 0.5,
        });
        let mut c = Controller::default();
        let opened = |c: &Controller| {
            let request = editor::Request::new("Plug-in".into(), knobs.to_vec(), None);
            editor::Editor::open(&request, &session, &c.pages.layout).unwrap()
        };
        let mut edit = opened(&c);
        assert_eq!(edit.names(0), ["Level", "Mix", "Level"]);
        edit.bind(0, 0, Some("id:4026531859"));
        edit.bind(0, 1, Some("id:99"));
        edit.bind(0, 2, None);
        c.apply_page(edit.save());

        assert_eq!(opened(&c).names(0), ["Level", "id:99"]);
        let page = c.page_at(&session, &knobs);
        assert_eq!(page.type_key, format!("plugin:{plugin}"));
        let last = named[2].1;
        assert!(
            matches!(&*page.knobs, [DeviceKnob::Hosted { address, .. }, DeviceKnob::Empty]
                if address.parameter == last)
        );

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Song.nota");
        let saved = ndms_storage::save_as(session.document(), &path).unwrap();
        let saved = ProjectSession::new(saved);
        c.pages.project_saved(&saved).unwrap();
        let mut other = Controller::default();
        other.pages.open(Some(&saved));
        assert_eq!(opened(&other).names(0), ["Level", "id:99"]);
    }

    #[test]
    fn f1055_knobs_open_on_notas_pages_and_another_device_starts_on_its_first() {
        use crate::midi_monitor::profiles::Catalog;
        let ctx = Context::default();
        // Volt lists its oscillators first. Nota's first page is the filter and the envelope.
        let synth = device(DeviceKind::Instrument, 6);
        let track = synth.track_id(0);
        let mut c = Controller::default();
        c.preferences.source = Some(Port {
            id: 1,
            name: "MiniLab 3 MIDI".into(),
        });
        c.rematch_profile(&Catalog::default());
        let show = |c: &mut Controller, session: &ProjectSession| {
            c.set_device_knobs(knobs(session));
            c.poll_edits(
                &ctx,
                (Some(session), track),
                (true, false),
                (None, None),
                &mut |_, _, _, _| {},
                None,
            );
            let page = c.device_knob_page(&c.device_knobs);
            page.iter().map(|k| k.name().to_owned()).collect::<Vec<_>>()
        };
        let shipped = &SHIPPED["builtin:inst:volt"];
        let expected = |page: usize| {
            let volt = knobs(&synth);
            let slots = shipped[page].params.iter().flatten();
            let names = slots.map(|slot| {
                let params = volt.iter().filter_map(DeviceKnob::parameter);
                let index = find("builtin:inst:volt", slot, params).unwrap();
                let mut params = volt.iter().filter_map(DeviceKnob::parameter);
                params
                    .find(|(known, _)| *known == index)
                    .unwrap()
                    .1
                    .to_owned()
            });
            names.collect::<Vec<_>>()
        };
        assert_eq!(show(&mut c, &synth), expected(0));
        assert_ne!(knobs(&synth)[0].name(), expected(0)[0]);
        assert_eq!(c.page_count(&c.device_knobs), shipped.len());
        assert_eq!(c.page_name(&c.device_knobs, 0), "Main");
        c.step_knob_page(1);
        assert_eq!(show(&mut c, &synth), expected(1));

        let compressor = device(DeviceKind::Audio, 1);
        show(&mut c, &compressor);
        assert_eq!(c.profile.surface_page, 0);
    }
}
