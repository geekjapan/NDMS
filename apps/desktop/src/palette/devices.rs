// SPDX-License-Identifier: AGPL-3.0-only
// Insertion targeting adapted from Nota PaletteTargets.cs and DeviceInsertService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::{Arc, OnceLock};

use eframe::egui::{self, Context, Id, Modifiers};
use ndms_instruments::factory_kits::{Kit, factory_kits};
use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_session::preset::{self, PresetPatch, PresetTarget};
use ndms_session::{
    Command, DeviceId, DeviceKind, PreparedFactoryMosaicPreset, SessionError, Stamp, TrackId,
    TrackKind,
};

use crate::devices_editor::{chain_rows, device_owner, registered_slug, stage_values};
use crate::settings::plugin_visibility::plugin_stage;
use crate::{
    Action, Desktop, View, Workspace,
    browser::{BrowserState, PaletteDevice, device_drop, mosaic_packs::PackPreset},
};

use super::{UsageKey, UserPresetId, semantic};

const MOSAIC: i32 = 17;
const STAGES: [DeviceKind; 3] = [DeviceKind::Instrument, DeviceKind::Audio, DeviceKind::Midi];

#[derive(Clone, PartialEq)]
enum Source {
    Builtin,
    Plugin(Box<PluginDescriptor>, String),
    Factory(&'static str),
    User(PresetPatch),
    Pack(Pack),
    /// The flag says whether the device can be made: a plug-in has to be in the approved catalog.
    Saved(PaletteDevice, bool),
    Kit(&'static str),
}

/// A Mosaic sound of an installed sample pack, and how the palette describes it.
#[derive(Clone)]
struct Pack {
    preset: Arc<PackPreset>,
    detail: String,
}

/// A new look at the folder lists the same preset again.
impl PartialEq for Pack {
    fn eq(&self, other: &Self) -> bool {
        (self.preset.pack(), &self.preset.name) == (other.preset.pack(), &other.preset.name)
    }
}

impl Source {
    fn usage_key(&self, stage: DeviceKind, builtin: i32, name: &str) -> UsageKey {
        match self {
            Self::Builtin => UsageKey::Builtin(stage, builtin),
            Self::Plugin(plugin, _) => UsageKey::Plugin(plugin.id),
            Self::Factory(id) => UsageKey::Factory(std::borrow::Cow::Borrowed(id)),
            Self::Kit(id) => UsageKey::Kit(builtin, std::borrow::Cow::Borrowed(id)),
            Self::User(_) | Self::Pack(_) | Self::Saved(..) => {
                UsageKey::User(UserPresetId::new(stage, builtin, name))
            }
        }
    }

    fn plugin(&self) -> Option<PluginId> {
        match self {
            Self::Plugin(plugin, _) => Some(plugin.id),
            Self::Saved(preset, _) => preset.plugin(),
            _ => None,
        }
    }

    /// The browser's source of a Mosaic sound, whose samples have to be read before it is used.
    fn sound(&self, builtin: i32) -> Option<device_drop::Source> {
        match self {
            Self::Pack(pack) => Some(device_drop::Source::Pack(pack.preset.clone())),
            Self::Factory(id) if builtin == MOSAIC => preset::browser_factory_catalog()
                .find(|row| row.id == *id)
                .map(device_drop::Source::Factory),
            _ => None,
        }
    }
}

pub(super) struct Entry {
    pub(super) name: String,
    pub(super) stage: DeviceKind,
    builtin: i32,
    source: Source,
    name_key: String,
    search: String,
    descriptor: semantic::Descriptor,
}

impl Entry {
    fn new(
        name: String,
        stage: DeviceKind,
        builtin: i32,
        source: Source,
        aliases: &str,
        descriptor: semantic::Descriptor,
    ) -> Self {
        let name_key = semantic::normalize(&name);
        let slug = registered_slug(stage, builtin).unwrap_or_default();
        let search = semantic::normalize(&format!("{name_key} {slug} {aliases} {}", family(stage)));
        Self {
            name,
            stage,
            builtin,
            source,
            name_key,
            search,
            descriptor,
        }
    }

    pub(super) fn category(&self) -> &str {
        match &self.source {
            Source::Plugin(_, detail) => detail,
            Source::Builtin => family(self.stage),
            Source::Factory(_) => "Factory preset",
            Source::User(_) | Source::Saved(..) => "User preset",
            Source::Pack(pack) => &pack.detail,
            Source::Kit(_) if self.builtin == 12 => "Rhythm · Drum kit",
            Source::Kit(_) => "Drum Rack · Drum kit",
        }
    }

    pub(super) fn id(&self) -> ItemId {
        ItemId {
            stage: self.stage,
            builtin: self.builtin,
            name: self.name.clone(),
            source: self.source.clone(),
        }
    }

    pub(super) fn preset(&self) -> bool {
        !matches!(self.source, Source::Builtin | Source::Plugin(..))
    }

    /// The browser's key of a device. Presets have no favorite and no tags of their own.
    pub(super) fn browser_key(&self) -> Option<String> {
        (!self.preset())
            .then(|| crate::browser::device_key(self.stage, self.builtin, self.source.plugin()))?
    }

    pub(super) fn score(
        &self,
        query: &semantic::Query,
        tags: semantic::Terms,
    ) -> Option<semantic::Match> {
        let lexical =
            score(&query.text, &self.name_key, &self.search).map(semantic::Match::lexical);
        if lexical.is_some_and(|hit| hit.rank <= 20) {
            return lexical;
        }
        let leftover = if query.lexical.is_empty() {
            Some(0)
        } else {
            score(&query.lexical, &self.name_key, &self.search)
        };
        let meaning = self.descriptor.score(query, tags, leftover);
        meaning
            .filter(|hit| lexical.is_none_or(|lexical| hit.rank < lexical.rank))
            .or(lexical)
    }

    pub(super) fn usage_key(&self) -> UsageKey {
        self.source.usage_key(self.stage, self.builtin, &self.name)
    }
}

pub(super) fn score(query: &str, name: &str, search: &str) -> Option<u8> {
    if query == name {
        return Some(0);
    }
    let mut score = 1;
    for term in query.split_whitespace() {
        if name.contains(term) {
            continue;
        }
        if search.contains(term) {
            score = score.max(2);
            continue;
        }
        if term.chars().count() < 3 {
            return None;
        }
        if name.split_whitespace().any(|word| one_edit(term, word)) {
            score = score.max(3);
            continue;
        }
        let mut text = name.chars();
        if !term
            .chars()
            .all(|letter| text.any(|candidate| candidate == letter))
        {
            return None;
        }
        score = score.max(4);
    }
    Some(score)
}

pub(super) fn one_edit(left: &str, right: &str) -> bool {
    let mut left = left.chars().peekable();
    let mut right = right.chars().peekable();
    while left.peek().is_some() && left.peek() == right.peek() {
        left.next();
        right.next();
    }
    let a = left.next();
    let b = right.next();
    left.clone().eq(right.clone())
        || b.into_iter().chain(right.clone()).eq(left.clone())
        || a.into_iter().chain(left.clone()).eq(right.clone())
        || (left.next() == b && right.next() == a && left.eq(right))
}

fn family(stage: DeviceKind) -> &'static str {
    match stage {
        DeviceKind::Instrument => "Instrument",
        DeviceKind::Audio => "Audio effect",
        DeviceKind::Midi => "MIDI effect",
    }
}

fn builtins() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        STAGES
            .into_iter()
            .flat_map(|stage| {
                crate::browser::palette_builtins(stage).map(
                    move |(builtin, name, aliases, category)| {
                        let (descriptor, keywords) = semantic::Descriptor::builtin(stage, builtin);
                        Entry::new(
                            name,
                            stage,
                            builtin,
                            Source::Builtin,
                            &format!("{aliases} {category} {keywords}"),
                            descriptor,
                        )
                    },
                )
            })
            .collect()
    })
}

fn factory() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        // Mosaic's own sounds come from the browser's catalog.
        preset::browser_factory_catalog()
            .map(|preset| {
                Entry::new(
                    preset.name().into(),
                    preset.kind,
                    preset.builtin_kind,
                    Source::Factory(&preset.id),
                    &preset.category,
                    semantic::Descriptor::preset(
                        preset.kind,
                        preset.builtin_kind,
                        &semantic::normalize(preset.name()),
                        &semantic::normalize(&preset.category),
                    ),
                )
            })
            .collect()
    })
}

fn kits() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        factory_kits()
            .iter()
            .flat_map(|kit| {
                [(4, "Drum Rack"), (12, "Rhythm")].map(|(kind, device)| {
                    let category = format!(
                        "{device} drum kit drums percussion ドラムキット {} {}",
                        kit.id, kit.blurb
                    );
                    Entry::new(
                        kit.name.clone(),
                        DeviceKind::Instrument,
                        kind,
                        Source::Kit(&kit.id),
                        &category,
                        semantic::Descriptor::preset(
                            DeviceKind::Instrument,
                            kind,
                            &semantic::normalize(&kit.name),
                            &semantic::normalize(&category),
                        ),
                    )
                })
            })
            .collect()
    })
}

pub(super) fn user_presets(browser: &BrowserState, plugins: &[Entry]) -> Vec<Entry> {
    browser
        .palette_presets()
        .map(|(name, patch)| {
            let descriptor = semantic::Descriptor::preset(
                patch.kind,
                patch.builtin_kind,
                &semantic::normalize(name),
                "",
            );
            Entry::new(
                name.to_owned(),
                patch.kind,
                patch.builtin_kind,
                Source::User(patch),
                "",
                descriptor,
            )
        })
        .chain(browser.palette_devices().map(|preset| {
            let (stage, builtin) = (preset.stage, preset.builtin);
            let device = preset.device_label.clone();
            let name = semantic::normalize(&preset.name);
            let descriptor = if preset.plugin().is_some() {
                semantic::Descriptor::plugin(&device, "", &name, stage).0
            } else {
                semantic::Descriptor::preset(stage, builtin, &name, "")
            };
            let available = preset.plugin().is_none_or(|id| {
                plugins
                    .iter()
                    .any(|entry| entry.stage == stage && entry.source.plugin() == Some(id))
            });
            Entry::new(
                preset.name.clone(),
                stage,
                builtin,
                Source::Saved(preset, available),
                &device,
                descriptor,
            )
        }))
        .chain(browser.listed_packs().iter().map(|preset| {
            let (stage, builtin) = (preset.patch.kind, preset.patch.builtin_kind);
            let pack = preset.pack();
            let detail = format!("Mosaic · {pack}");
            Entry::new(
                preset.name.clone(),
                stage,
                builtin,
                Source::Pack(Pack {
                    preset: preset.clone(),
                    detail: detail.clone(),
                }),
                &format!("{detail} pack"),
                semantic::Descriptor::preset(
                    stage,
                    builtin,
                    &semantic::normalize(&preset.name),
                    &semantic::normalize(pack),
                ),
            )
        }))
        .collect()
}

pub(super) fn plugin_entry(plugin: &PluginDescriptor) -> Option<Entry> {
    use crate::settings::plugin_visibility::Format;
    let stage = plugin_stage(plugin)?;
    let format = Format::of(plugin.id).label();
    let vendor = match plugin.id {
        PluginId::AppleLowPass => Some("Apple"),
        _ => plugin.vendor.as_deref(),
    };
    let detail = vendor.filter(|name| !name.trim().is_empty()).map_or_else(
        || format.to_owned(),
        |vendor| format!("{vendor} · {format}"),
    );
    let category = plugin.category.as_deref().unwrap_or_default();
    let (descriptor, keywords) =
        semantic::Descriptor::plugin(&plugin.name, vendor.unwrap_or_default(), category, stage);
    let aliases = format!("{detail} {category} plugin {keywords}");
    Some(Entry::new(
        plugin.name.clone(),
        stage,
        -1,
        Source::Plugin(Box::new(plugin.clone()), detail),
        &aliases,
        descriptor,
    ))
}

pub(super) fn entries<'a>(
    prefix: Option<char>,
    plugins: &'a [Entry],
    user: &'a [Entry],
) -> impl Iterator<Item = &'a Entry> {
    let devices = (prefix != Some('#'))
        .then(|| builtins().iter().chain(plugins))
        .into_iter()
        .flatten();
    let presets = (prefix != Some('+'))
        .then(|| factory().iter().chain(kits()).chain(user))
        .into_iter()
        .flatten();
    devices.chain(presets)
}

#[derive(Clone, PartialEq)]
pub(super) struct ItemId {
    stage: DeviceKind,
    builtin: i32,
    name: String,
    source: Source,
}

impl ItemId {
    fn patch(&self, browser: &BrowserState) -> Option<(PresetPatch, (String, String))> {
        match &self.source {
            Source::Builtin | Source::Plugin(..) | Source::Saved(..) | Source::Kit(_) => None,
            Source::Factory(id) => preset::browser_factory_catalog()
                .find(|row| {
                    row.id == *id && row.kind == self.stage && row.builtin_kind == self.builtin
                })
                .and_then(|row| {
                    Some((row.placement_patch()?, (row.id.clone(), row.name().into())))
                }),
            Source::Pack(Pack { preset, .. }) => {
                Some((preset.patch.clone(), (String::new(), preset.name.clone())))
            }
            Source::User(expected) => browser
                .palette_presets()
                .find(|(name, patch)| *name == self.name && patch == expected)
                .map(|(name, patch)| (patch, (name.into(), name.into()))),
        }
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct Target {
    pub(super) track: Option<TrackId>,
    pub(super) anchor: Option<DeviceId>,
}

impl Target {
    pub(super) fn snapshot(app: &Desktop, ctx: &Context, workspace: &Workspace) -> (Self, bool) {
        let frame = ctx.cumulative_frame_nr();
        let dock =
            ctx.data(|data| data.get_temp::<(u64, egui::Rect)>(Id::new("palette-device-dock")));
        let bounds = dock
            .filter(|(drawn, _)| frame.saturating_sub(*drawn) <= 1)
            .map(|(_, bounds)| bounds);
        let from_chain = super::device_chain_has_focus(ctx, bounds);
        let track = if !from_chain
            && app.view == View::Session
            && let Some(crate::studio::SessionSelection::Slot { track, .. }) =
                app.studio.session_selection(&workspace.session)
        {
            Some(track)
        } else {
            workspace.selected_track_or_master()
        };
        let anchor = track
            .filter(|_| from_chain)
            .and_then(|track| app.device_editor.palette_anchor(&workspace.session, track));
        (Self { track, anchor }, from_chain)
    }

    pub(super) fn destination(
        self,
        entry: &Entry,
        mode: Mode,
        workspace: &Workspace,
    ) -> Result<Destination, &'static str> {
        self.resolve(entry.stage, entry.builtin, &entry.source, mode, workspace)
    }

    fn resolve(
        self,
        stage: DeviceKind,
        builtin: i32,
        source: &Source,
        mode: Mode,
        workspace: &Workspace,
    ) -> Result<Destination, &'static str> {
        if matches!(source, Source::Saved(_, false)) {
            return Err("The preset's plug-in is not in the approved catalog.");
        }
        let session = &workspace.session;
        let instrument = stage == DeviceKind::Instrument;
        let track = match self.track {
            Some(track) => track,
            None if instrument => return Ok(Destination::New),
            None => return Err("Select a track to add this effect."),
        };
        let (node, _) = device_owner(session, track).ok_or("The original track was removed.")?;
        let midi_track = node["type"] == 1;
        if instrument && (mode.new_track || !midi_track) {
            return Ok(Destination::New);
        }
        if matches!(source, Source::Kit(_))
            && (!matches!(node["instrument"]["kind"].as_i64(), Some(4 | 12))
                || node["instrument"]["pluginId"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty()))
        {
            return Ok(Destination::New);
        }
        if !node["frozenState"].is_null() && node["frozenState"] != "" {
            return Err("The target track is frozen.");
        }
        if matches!(source, Source::Kit(_)) {
            return Ok(Destination::Apply { track });
        }
        if stage == DeviceKind::Midi && !midi_track {
            return Err("MIDI effects require an instrument track.");
        }
        if track == TrackId::MASTER && stage == DeviceKind::Audio && builtin == 28 {
            return Err("Custom devices on Master need their source reviewed first.");
        }
        let anchor = self
            .anchor
            .map(|device| {
                STAGES
                    .into_iter()
                    .find_map(|kind| {
                        (0..stage_values(node, kind).len())
                            .find(|&index| session.device_id(track, kind, index) == Some(device))
                            .map(|index| (device, kind, index))
                    })
                    .ok_or("The original device was removed.")
            })
            .transpose()?;
        let values = stage_values(node, stage);
        if instrument {
            return match node["instrument"]["kind"].as_i64() {
                None | Some(-2) => Ok(Destination::Insert { track, index: 0 }),
                // Nota starts a track for a saved device on a rack and loads it into the same
                // Custom instrument or plug-in (DeviceInsertService.cs:584-626).
                Some(3 | 4) if matches!(source, Source::Saved(..)) => Ok(Destination::New),
                Some(-1 | 20)
                    if let Source::Saved(preset, _) = source
                        && holds(preset, &node["instrument"]) =>
                {
                    Ok(Destination::Apply { track })
                }
                Some(current)
                    if matches!(
                        source,
                        Source::Factory(_) | Source::User(_) | Source::Pack(_)
                    ) && current == i64::from(builtin) =>
                {
                    Ok(Destination::Apply { track })
                }
                Some(3 | 4)
                    if matches!(
                        source,
                        Source::Factory(_) | Source::User(_) | Source::Pack(_)
                    ) =>
                {
                    Ok(Destination::New)
                }
                Some(3 | 4) if matches!(builtin, 3 | 4 | 20) => {
                    Err("Use a new track for this instrument.")
                }
                Some(current @ (3 | 4)) => {
                    let rack = session
                        .device_id(track, stage, 0)
                        .ok_or("The rack was removed.")?;
                    Ok(Destination::Rack {
                        track,
                        rack,
                        drum: current == 4,
                    })
                }
                Some(current)
                    if matches!(current, -1 | 20)
                        || u32::try_from(current)
                            .is_ok_and(DeviceKind::supports_builtin_instrument) =>
                {
                    if matches!(current, -1 | 20) || matches!(builtin, -1 | 20) {
                        let device = session
                            .device_id(track, stage, 0)
                            .ok_or("The instrument was removed.")?;
                        Ok(Destination::Replace {
                            track,
                            index: 0,
                            device,
                        })
                    } else {
                        Ok(Destination::ReplaceInstrument { track })
                    }
                }
                Some(_) => Err("Use a new track to preserve the current instrument."),
            };
        }
        match anchor {
            Some((device, kind, index)) if kind == stage && mode.replace => {
                Ok(Destination::Replace {
                    track,
                    index,
                    device,
                })
            }
            Some((_, kind, index)) if kind == stage => Ok(Destination::Insert {
                track,
                index: index + 1,
            }),
            Some((_, DeviceKind::Instrument, _)) if stage == DeviceKind::Audio => {
                Ok(Destination::Insert { track, index: 0 })
            }
            _ => Ok(Destination::Insert {
                track,
                index: values.len(),
            }),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Mode {
    pub(super) new_track: bool,
    replace: bool,
    pub(super) keep_open: bool,
}

impl From<Modifiers> for Mode {
    fn from(modifiers: Modifiers) -> Self {
        Self {
            new_track: modifiers.command,
            replace: modifiers.alt,
            keep_open: modifiers.shift,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Destination {
    New,
    Insert {
        track: TrackId,
        index: usize,
    },
    Apply {
        track: TrackId,
    },
    ReplaceInstrument {
        track: TrackId,
    },
    Replace {
        track: TrackId,
        index: usize,
        device: DeviceId,
    },
    Rack {
        track: TrackId,
        rack: DeviceId,
        drum: bool,
    },
}

impl Destination {
    pub(super) fn confirmation(self, entry: &Entry, workspace: &Workspace) -> Option<String> {
        let (track, index) = match self {
            Self::Replace { track, index, .. } => {
                let (node, _) = device_owner(&workspace.session, track).expect("resolved track");
                let value = &stage_values(node, entry.stage)[index];
                let kind = crate::devices_editor::builtin_kind(entry.stage, value);
                if !matches!(
                    (entry.stage, kind),
                    (DeviceKind::Instrument, _)
                        | (DeviceKind::Audio, Some(-1 | 5 | 28))
                        | (DeviceKind::Midi, Some(6 | 7))
                ) && value["pluginId"].is_null()
                    && value["state"].is_null()
                    && entry.source.plugin().is_none()
                {
                    return None;
                }
                (track, index)
            }
            Self::Apply { track } | Self::ReplaceInstrument { track } => {
                let session = &workspace.session;
                let row = session.track_index(track).expect("resolved track");
                if crate::devices_editor::pristine_instrument(
                    &session.document().manifest()["tracks"][row]["instrument"],
                ) {
                    return None;
                }
                (track, 0)
            }
            _ => return None,
        };
        let current = card_label(workspace, track, entry.stage, index)
            .unwrap_or_else(|| family(entry.stage).into());
        let title = target_name(workspace, track);
        let mut question = format!("Replace {current} with {} on {title}?", entry.name);
        if matches!(self, Self::Replace { .. }) {
            question.push_str(
                "\nThis removes routing, automation and mappings tied to the old device.",
            );
        }
        if entry.source.plugin().is_some() && !matches!(self, Self::Apply { .. }) {
            question.push_str("\nThe new plug-in starts bypassed and requires approval.");
        }
        Some(question)
    }

    pub(super) fn label(self, entry: &Entry, workspace: &Workspace) -> String {
        let (track, detail) = match self {
            Self::New => return "→ New instrument track".into(),
            Self::Apply { track } | Self::ReplaceInstrument { track } => {
                let name = card_label(workspace, track, DeviceKind::Instrument, 0)
                    .unwrap_or_else(|| "instrument".into());
                let verb = if matches!(self, Self::Apply { .. }) {
                    "apply to"
                } else {
                    "replace"
                };
                (track, format!("{verb} {name}"))
            }
            Self::Rack { track, drum, .. } => (
                track,
                if drum {
                    "new drum pad"
                } else {
                    "new rack chain"
                }
                .into(),
            ),
            Self::Replace { track, index, .. } => {
                let name = card_label(workspace, track, entry.stage, index).unwrap_or_default();
                (track, format!("replace {name}"))
            }
            Self::Insert { track, index } => {
                let detail = if entry.stage == DeviceKind::Instrument {
                    "instrument slot".into()
                } else if let Some(name) = index
                    .checked_sub(1)
                    .and_then(|index| card_label(workspace, track, entry.stage, index))
                {
                    format!("after {name}")
                } else if entry.stage == DeviceKind::Audio
                    && let Some(name) = card_label(workspace, track, DeviceKind::Instrument, 0)
                {
                    format!("after {name}")
                } else {
                    format!("{} chain", family(entry.stage))
                };
                (track, detail)
            }
        };
        format!("→ {} · {detail}", target_name(workspace, track))
    }
}

/// Whether `instrument` is the Custom instrument or plug-in of `preset`.
fn holds(preset: &PaletteDevice, instrument: &serde_json::Value) -> bool {
    match preset.plugin() {
        Some(plugin) => instrument["pluginId"] == serde_json::json!(plugin),
        None => instrument["kind"] == preset.builtin,
    }
}

fn target_name(workspace: &Workspace, track: TrackId) -> &str {
    if track == TrackId::MASTER {
        return "Master";
    }
    let track = workspace.song.track(track);
    track.map_or("Track", |track| track.title.as_str())
}

fn card_label(
    workspace: &Workspace,
    track: TrackId,
    stage: DeviceKind,
    index: usize,
) -> Option<String> {
    let session = &workspace.session;
    let (node, _) = device_owner(session, track)?;
    chain_rows(session, track, node, stage)
        .nth(index)
        .map(|(_, name, _)| name)
}

pub(crate) struct Insert {
    stamp: Stamp,
    target: Target,
    item: ItemId,
    mode: Mode,
}

impl Insert {
    pub(super) fn new(stamp: Stamp, target: Target, entry: &Entry, mode: Mode) -> Self {
        Self {
            stamp,
            target,
            item: entry.id(),
            mode,
        }
    }

    fn commands(
        &self,
        workspace: &Workspace,
        browser: &BrowserState,
        sound: Option<PreparedFactoryMosaicPreset>,
    ) -> Result<(TrackId, usize, Vec<Command>, bool), SessionError> {
        use Destination::*;
        const UNAVAILABLE: SessionError =
            SessionError::InvalidEdit("the preset is no longer available");
        let session = &workspace.session;
        let item = &self.item;
        let patch = item.patch(browser);
        if matches!(item.source, Source::Factory(_) | Source::User(_)) && patch.is_none() {
            return Err(UNAVAILABLE);
        }
        let destination = self
            .target
            .resolve(item.stage, item.builtin, &item.source, self.mode, workspace)
            .map_err(SessionError::InvalidEdit)?;
        let saved = match &item.source {
            Source::Saved(preset, _) if browser.palette_devices().all(|row| row != *preset) => {
                return Err(UNAVAILABLE);
            }
            Source::Saved(preset, _) => Some(preset),
            _ => None,
        };
        let setup = |track, index| match &item.source {
            Source::Plugin(plugin, _) => vec![Command::InsertNamedHostedPlugin {
                track,
                index: (item.stage == DeviceKind::Audio).then_some(index),
                plugin_id: plugin.id,
                name: item.name.clone(),
            }],
            Source::Saved(preset, _) => preset.insert(track, index),
            _ => vec![Command::InsertDevice {
                track,
                kind: item.stage,
                builtin_kind: item.builtin,
                index,
            }],
        };
        let (track, index, mut commands) = match destination {
            New => {
                let reservation = session.reserve_track();
                let track = reservation.id();
                let mut commands =
                    if item.builtin == 20 || saved.is_some() || item.source.plugin().is_some() {
                        let mut commands = vec![Command::CreateReservedTrack {
                            reservation,
                            kind: TrackKind::Instrument,
                            name: item.name.clone(),
                        }];
                        commands.extend(setup(track, 0));
                        commands
                    } else {
                        vec![
                            Command::CreateReservedInstrumentTrack {
                                reservation,
                                kind: item.builtin as u32,
                            },
                            Command::RenameTrack {
                                track,
                                name: item.name.clone(),
                            },
                        ]
                    };
                // Nota gives a starter clip to an instrument or a kit, not to a preset
                // (DeviceInsertService.cs:188, 613-630 and 668).
                if patch.is_none() && saved.is_none() {
                    commands.push(Command::CreateMidiClip {
                        track,
                        start_beat: 0.0,
                        length_beats: 4.0,
                    });
                }
                (track, 0, commands)
            }
            Insert { track, index } => (track, index, setup(track, index)),
            Replace {
                track,
                index,
                device,
            } => {
                let mut commands = vec![Command::RemoveDevice { device }];
                commands.extend(setup(track, index));
                (track, index, commands)
            }
            ReplaceInstrument { track } => {
                let mut commands = vec![Command::ReplaceBuiltinInstrument {
                    track,
                    kind: item.builtin as u32,
                }];
                if let Some(preset) = saved {
                    commands.push(preset.load(track, 0, None));
                }
                (track, 0, commands)
            }
            Apply { track } => {
                let mut commands = Vec::new();
                if let Some(preset) = saved {
                    let device = session.device_id(track, item.stage, 0);
                    commands.push(preset.load(track, 0, device));
                }
                (track, 0, commands)
            }
            Rack { track, rack, drum } => {
                use ndms_session::RackEdit;
                let edit = match &item.source {
                    Source::Plugin(plugin, _) => RackEdit::AddHostedInstrumentChain {
                        plugin_id: plugin.id,
                    },
                    _ => RackEdit::AddChain {
                        instrument_kind: Some(item.builtin),
                    },
                };
                let mut commands = vec![Command::EditRack { rack, edit }];
                if drum {
                    let state = session.rack_state(rack)?;
                    let note = (36..52)
                        .find(|note| {
                            !state
                                .chains
                                .iter()
                                .any(|chain| chain.trigger == i32::from(*note))
                        })
                        .ok_or(SessionError::InvalidEdit("all drum pads are in use"))?;
                    commands.push(Command::EditRack {
                        rack,
                        edit: RackEdit::SetChainTrigger {
                            chain: state.chains.len(),
                            note,
                        },
                    });
                }
                (track, 0, commands)
            }
        };
        if let Some(preset) = sound {
            commands.push(Command::LoadFactoryMosaicPreset {
                track,
                chain: None,
                preset,
            });
        }
        if let Some((patch, tag)) = patch {
            commands.push(Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index },
                patch,
                tag: Some(tag),
            });
        }
        Ok((track, index, commands, matches!(destination, New)))
    }
}

pub(crate) struct UndoNotice {
    pub(super) viewport: egui::ViewportId,
    pub(super) stamp: Stamp,
    pub(super) message: String,
    pub(super) expires: f64,
}

pub(crate) struct PendingKit {
    stamp: Stamp,
    viewport: egui::ViewportId,
    target: Target,
    keep_open: bool,
    kit: &'static Kit,
    name: String,
    usage: UsageKey,
}

/// A Mosaic sound whose samples are being read. It then goes where the user asked for it.
pub(crate) struct PendingSound {
    insert: Insert,
    place: Place,
    load: device_drop::MosaicLoad,
}

/// Where the palette was open.
#[derive(Clone, Copy)]
struct Place {
    viewport: egui::ViewportId,
    modular: bool,
}

impl Desktop {
    /// Reports whether the palette asked for the kit that has just landed on `track`.
    pub(crate) fn finish_palette_kit(
        &mut self,
        ctx: &Context,
        previous: Stamp,
        track: TrackId,
    ) -> bool {
        let Some(request) = self
            .palette_kit
            .take()
            .filter(|request| request.stamp == previous)
        else {
            return false;
        };
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let session = &workspace.session;
        let stamp = session.stamp();
        let device = session.device_id(track, DeviceKind::Instrument, 0);
        let kit = request.kit;
        let matches_kit = if let Ok(state) = session.rhythm_state(track) {
            state.factory_kit_id.as_deref() == Some(&kit.id)
        } else {
            device
                .and_then(|id| session.rack_state(id).ok())
                .is_some_and(|state| {
                    state.chains.len() == kit.pads.len()
                        && kit.pads.iter().all(|pad| {
                            state.chains.iter().any(|chain| {
                                chain.trigger == i32::from(pad.note) && chain.name == pad.name
                            })
                        })
                })
        };
        if !matches_kit || stamp == previous {
            return false;
        }
        self.palette_usage.record(request.usage, true);
        self.palette_undo = Some(UndoNotice {
            viewport: request.viewport,
            stamp,
            message: format!("Applied {}", request.name),
            expires: ctx.input_for(request.viewport, |input| input.time) + 5.0,
        });
        if request.keep_open
            && self.palette_host == request.viewport
            && let Some(palette) = &mut self.palette
            && palette.device_target == request.target
        {
            palette.device_target = Target {
                track: Some(track),
                anchor: device,
            };
            palette.focus_search = true;
            ctx.request_repaint_of(request.viewport);
        }
        true
    }

    /// Rhythm arrives with its default kit, prepared off the UI thread, in one edit. Returns the
    /// kit when the item went that way.
    fn insert_palette_rhythm(&self, insert: &Insert, ctx: &Context) -> Option<&'static Kit> {
        use crate::arrangement::add_track::{AddTrack, NewTrack};
        use crate::browser::{
            DEFAULT_RHYTHM_KIT,
            device_drop::{Placement, RHYTHM},
        };
        let item = &insert.item;
        if !matches!(item.source, Source::Builtin)
            || (item.stage, item.builtin) != (DeviceKind::Instrument, RHYTHM)
        {
            return None;
        }
        let kit = factory_kits()
            .iter()
            .find(|kit| kit.id == DEFAULT_RHYTHM_KIT)?;
        let target = match insert
            .target
            .resolve(
                item.stage,
                item.builtin,
                &item.source,
                insert.mode,
                self.workspace.as_ref()?,
            )
            .ok()?
        {
            Destination::New => device_drop::Target::AddTrack(AddTrack {
                kind: NewTrack::RHYTHM,
                after: None,
            }),
            Destination::Insert { track, .. }
            | Destination::Replace { track, .. }
            | Destination::ReplaceInstrument { track } => device_drop::Target::Track {
                track,
                scene: 0,
                // The palette has already asked about an instrument whose routing goes with it.
                placement: Placement::ReplaceInstrument { ask: false },
            },
            // Nota adds a plain Rhythm to a rack chain or pad.
            Destination::Rack { .. } | Destination::Apply { .. } => return None,
        };
        device_drop::Source::Builtin(item.stage, item.builtin).queue(ctx, insert.stamp, target);
        Some(kit)
    }

    pub(crate) fn insert_palette_item(&mut self, insert: Insert, ctx: &Context) {
        if self.palette.as_ref().is_none_or(|palette| {
            palette.generation != insert.stamp.generation || palette.device_target != insert.target
        }) || !self.palette_available()
            || !ctx.input_for(self.palette_host, super::input_focused)
            || self.palette_host == egui::ViewportId::ROOT && (self.ime_active || self.ime_input)
            || self.palette_edit_waits_while(self.recording_locks_panels())
            || self.panels_blocked()
        {
            return;
        }
        // The samples of a kit load in the background and would miss the take's own edits.
        let kit = matches!(insert.item.source, Source::Kit(_));
        if self.palette_edit_waits_while(kit && self.recording.busy()) {
            return;
        }
        let workspace = self.workspace.as_ref().expect("palette needs a workspace");
        if workspace.session.stamp() != insert.stamp {
            self.palette.as_mut().unwrap().device_notice =
                Some("The project changed before the palette item could be inserted.".into());
            return;
        }
        if let Some(id) = insert.item.source.plugin()
            && (!self.settings.current.plugin_visibility.enabled(id)
                || !self
                    .device_editor
                    .browser_plugin_catalog(insert.stamp.generation)
                    .iter()
                    .any(|row| match &insert.item.source {
                        Source::Plugin(plugin, _) => row == &**plugin,
                        _ => row.id == id && plugin_stage(row) == Some(insert.item.stage),
                    }))
        {
            self.palette.as_mut().unwrap().device_notice =
                Some("The plug-in is no longer available in the approved catalog.".into());
            return;
        }
        if let Source::Kit(id) = insert.item.source {
            let Some(kit) = factory_kits().iter().find(|kit| kit.id == id) else {
                return;
            };
            let track = match insert.target.resolve(
                insert.item.stage,
                insert.item.builtin,
                &insert.item.source,
                insert.mode,
                workspace,
            ) {
                Ok(Destination::New) => None,
                Ok(Destination::Apply { track }) => Some(track),
                _ => return,
            };
            crate::devices_editor::factory_kits::BrowserKit::new(
                insert.stamp,
                kit,
                insert.item.builtin == 12,
            )
            .enqueue(ctx, &workspace.session, track);
            self.await_palette_kit(insert, kit, kit.name.clone(), ctx);
            return;
        }
        if let Some(kit) = self.insert_palette_rhythm(&insert, ctx) {
            let name = insert.item.name.clone();
            self.await_palette_kit(insert, kit, name, ctx);
            return;
        }
        let place = Place {
            viewport: self.palette_host,
            modular: self
                .palette
                .as_ref()
                .is_some_and(|palette| palette.modular.is_some()),
        };
        if let Some(source) = insert.item.source.sound(insert.item.builtin)
            && let Some(load) = device_drop::load_sound(&source, ctx)
        {
            let keep_open = insert.mode.keep_open;
            self.palette_sound = Some(PendingSound {
                insert,
                place,
                load,
            });
            if !keep_open {
                self.toggle_palette(ctx);
            }
            return;
        }
        let failure = self.place_palette_item(&insert, None, place, ctx).err();
        let failed = failure.is_some();
        if let Some(palette) = &mut self.palette {
            palette.device_notice = failure;
        }
        if !failed && !insert.mode.keep_open && self.palette.is_some() {
            self.toggle_palette(ctx);
        }
    }

    /// Places a sound whose samples have been read since the palette asked for it.
    pub(crate) fn finish_palette_sound(&mut self, ctx: &Context) {
        let Some(sound) = self
            .palette_sound
            .as_ref()
            .and_then(|pending| pending.load.get())
        else {
            return;
        };
        if self.recording.busy() || self.device_editing_blocked() {
            return;
        }
        let sound = sound.clone();
        let PendingSound { insert, place, .. } = self.palette_sound.take().expect("ready sound");
        let result = sound.and_then(|sound| {
            let session = self.workspace.as_ref().map(|workspace| &workspace.session);
            if session.is_none_or(|session| session.stamp() != insert.stamp) {
                return Err(
                    "The project changed before the palette item could be inserted.".into(),
                );
            }
            self.place_palette_item(&insert, Some(sound), place, ctx)
        });
        if let Err(problem) = result {
            self.status(problem);
        }
        ctx.request_repaint();
    }

    fn place_palette_item(
        &mut self,
        insert: &Insert,
        sound: Option<PreparedFactoryMosaicPreset>,
        place: Place,
        ctx: &Context,
    ) -> Result<(), String> {
        let workspace = self.workspace.as_ref().expect("palette needs a workspace");
        let (track, index, commands, new_track) = insert
            .commands(workspace, &self.browser, sound)
            .map_err(|error| error.to_string())?;
        let commands = self.fill_custom_starters(&commands).into_owned();
        let mut result = Ok(());
        self.edit(ctx, |session| {
            let edit = session.apply(insert.stamp, &commands);
            result = edit.as_ref().map(|_| ()).map_err(ToString::to_string);
            edit
        });
        self.playback.custom_approvals().forget_expected();
        result?;
        let workspace = self.workspace.as_mut().expect("palette needs a workspace");
        let stamp = workspace.session.stamp();
        if new_track {
            workspace.arrangement.select_added_track(track);
        } else if track == TrackId::MASTER {
            workspace.arrangement.select_master();
        } else if workspace.selected_track() != Some(track) {
            workspace.arrangement.select(track);
        }
        self.browser
            .remember_instrument(&workspace.session, track, &commands);
        let device = workspace.session.device_id(track, insert.item.stage, index);
        if let Some(device) = device {
            self.device_editor
                .select_palette_device(stamp, track, device);
        }
        if !place.modular {
            self.show_devices_detail();
        }
        let message = format!("Applied {}", insert.item.name);
        self.palette_usage.record(
            insert
                .item
                .source
                .usage_key(insert.item.stage, insert.item.builtin, &insert.item.name),
            true,
        );
        if stamp != insert.stamp {
            self.palette_undo = Some(UndoNotice {
                viewport: place.viewport,
                stamp,
                message,
                expires: ctx.input_for(place.viewport, |input| input.time) + 5.0,
            });
        }
        if insert.mode.keep_open
            && self.palette_host == place.viewport
            && let Some(palette) = &mut self.palette
            && palette.device_target == insert.target
        {
            palette.device_target = Target {
                track: Some(track),
                anchor: device,
            };
            palette.focus_search = true;
            ctx.request_repaint_of(place.viewport);
        }
        Ok(())
    }

    fn await_palette_kit(
        &mut self,
        insert: Insert,
        kit: &'static Kit,
        name: String,
        ctx: &Context,
    ) {
        let item = &insert.item;
        self.palette_kit = Some(PendingKit {
            stamp: insert.stamp,
            viewport: self.palette_host,
            target: insert.target,
            keep_open: insert.mode.keep_open,
            kit,
            name,
            usage: item.source.usage_key(item.stage, item.builtin, &item.name),
        });
        if !insert.mode.keep_open {
            self.toggle_palette(ctx);
        }
    }

    pub(crate) fn undo_palette_item(&mut self, stamp: Stamp, ctx: &Context) {
        if !self.palette_available()
            || self.recording.busy() && !self.take_follows(&Action::Undo)
            || self.panels_blocked()
        {
            return;
        }
        if self.workspace.as_ref().is_some_and(|workspace| {
            workspace.session.stamp() == stamp && workspace.session.can_undo()
        }) {
            self.palette_undo = None;
            self.edit(ctx, |session| session.undo(stamp));
        }
    }

    pub(crate) fn show_palette_undo(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        if self.palette.is_some() || !self.palette_available() || self.panels_blocked() {
            return;
        }
        UndoNotice::show(
            &mut self.palette_undo,
            ctx,
            actions,
            self.workspace.as_ref().unwrap().session.stamp(),
            self.settings.preview().ui_language(),
        );
    }
}

impl UndoNotice {
    pub(crate) fn show(
        slot: &mut Option<Self>,
        ctx: &Context,
        actions: &mut Vec<Action>,
        stamp: Stamp,
        language: crate::settings::Language,
    ) {
        let Some(notice) = slot
            .as_ref()
            .filter(|notice| notice.viewport == ctx.viewport_id())
        else {
            return;
        };
        let remaining = notice.expires - ctx.input(|input| input.time);
        if remaining <= 0.0 || stamp != notice.stamp {
            *slot = None;
            return;
        }
        ctx.request_repaint_after_secs(remaining as f32);
        egui::Area::new(Id::new("palette undo"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -32.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(&notice.message).truncate());
                        let undo = ui.button(language.text("Undo"));
                        undo.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                true,
                                language.text("Undo palette insertion"),
                            )
                        });
                        if undo.clicked() {
                            actions.push(Action::UndoPaletteItem(notice.stamp));
                        }
                    });
                });
            });
    }
}

#[test]
fn grain_palette_replacement_matches_a_fresh_preset() {
    let ctx = Context::default();
    let browser = BrowserState::default();
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":10}}]
        }))
        .unwrap();
    let mut workspace = Workspace::new(doc, &ctx, false);
    let track = workspace.session.track_id(0).unwrap();
    let target = Target {
        track: Some(track),
        anchor: None,
    };
    let mut select = |id: &str| {
        let entry = factory()
            .iter()
            .find(|entry| matches!(entry.source, Source::Factory(name) if name == id))
            .unwrap();
        let stamp = workspace.session.stamp();
        let insert = Insert::new(stamp, target, entry, Mode::default());
        let (_, _, commands, _) = insert.commands(&workspace, &browser, None).unwrap();
        workspace.session.apply_manual(stamp, &commands).unwrap();
        preset::capture(&workspace.session, track, DeviceKind::Instrument, 0)
            .unwrap()
            .1
    };
    let fresh = select("grain/Glass Pad");
    let shimmer = select("grain/Shimmer");
    assert_ne!(shimmer, fresh);
    assert_eq!(select("grain/Glass Pad"), fresh);
    let session = &mut workspace.session;
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        preset::capture(session, track, DeviceKind::Instrument, 0)
            .unwrap()
            .1,
        shimmer
    );
}
