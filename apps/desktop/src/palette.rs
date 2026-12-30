// SPDX-License-Identifier: AGPL-3.0-only
// Palette and tool form workflow adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use std::borrow::Cow;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Context, Id, Key, Modifiers, Ui};
use ndms_scripts::{ParameterKind, ToolAccess, ToolParameter};
use ndms_session::{ClipId, DeviceKind, Stamp, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::editor::{Editor, EnvelopeCommand, EnvelopeContext, EnvelopeTarget, RollClip};
use crate::record::RecordingAction;
use crate::scripting::PaletteTool;
use crate::settings::Shortcut;
use crate::settings::keys::{is_chord, is_pressed, take_presses};
use crate::{Action, Desktop, View, Workspace, theme};

pub(crate) mod commands;
mod devices;
mod search;
mod semantic;
mod session;
pub(crate) use devices::{Insert, PendingKit, PendingSound, UndoNotice};
pub(crate) use session::SessionStep;

pub(crate) struct Palette {
    generation: u64,
    settings_only: bool,
    suggestions: Suggestions,
    target: Option<(Stamp, ClipId)>,
    envelope_target: Option<EnvelopeTarget>,
    query: String,
    index: usize,
    selected_tool: Option<PaletteTool>,
    selected_device: Option<devices::ItemId>,
    selected_navigation: Option<UsageKey>,
    modular: Option<ModularTarget>,
    device_target: devices::Target,
    device_notice: Option<String>,
    replacement: Option<(String, Insert)>,
    focus_search: bool,
    form: Option<Form>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum UsageKey {
    Command(PaletteCommand),
    #[serde(skip)]
    Track(u64, Option<TrackId>),
    Builtin(DeviceKind, i32),
    Plugin(ndms_plugins::PluginId),
    Factory(Cow<'static, str>),
    Kit(i32, Cow<'static, str>),
    User(UserPresetId),
    Modular(u8),
}

#[derive(Clone, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct UserPresetId {
    stage: DeviceKind,
    builtin: i32,
    name: String,
}

impl UserPresetId {
    pub(crate) fn new(stage: DeviceKind, builtin: i32, name: &str) -> Self {
        Self {
            stage,
            builtin,
            name: name.into(),
        }
    }

    fn valid(&self) -> bool {
        ndms_session::preset::valid_preset_name(&self.name)
    }
}

#[derive(Deserialize, Serialize)]
struct StoredUsage<T> {
    recent: Vec<T>,
    counts: Vec<(T, u32, u64)>,
}

impl UsageKey {
    fn persistent(&self) -> bool {
        match self {
            Self::Track(..) => false,
            Self::Command(PaletteCommand::Standard(id)) => {
                id.info().is_some() || SessionStep::ALL.iter().any(|row| row.1 == *id)
            }
            Self::User(id) => id.valid(),
            Self::Factory(id) => {
                ndms_session::preset::browser_factory_catalog().any(|row| row.id == *id)
            }
            Self::Kit(4 | 12, id) => ndms_instruments::factory_kits::factory_kits()
                .iter()
                .any(|kit| kit.id == *id),
            Self::Kit(..) => false,
            Self::Modular(kind) => usize::from(*kind) < MODULAR_NODES.len(),
            _ => true,
        }
    }
}

#[derive(Default)]
pub(crate) struct Usage {
    recent: Vec<UsageKey>,
    counts: Vec<(UsageKey, u32, u64)>,
}

fn usage_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Usage {
    const STORAGE_KEY: &str = "palette_usage";
    const MAX_RECENT: usize = 5;
    const MAX_COUNTS: usize = 400;

    pub(crate) fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let Some(storage) = storage else {
            return Self::default();
        };
        let stored = eframe::get_value::<StoredUsage<UsageKey>>(storage, Self::STORAGE_KEY)
            .or_else(|| {
                let old = eframe::get_value::<StoredUsage<UserPresetId>>(
                    storage,
                    "palette_user_preset_usage",
                )?;
                Some(StoredUsage {
                    recent: old.recent.into_iter().map(UsageKey::User).collect(),
                    counts: old
                        .counts
                        .into_iter()
                        .map(|(id, count, last)| (UsageKey::User(id), count, last))
                        .collect(),
                })
            });
        let Some(stored) = stored else {
            return Self::default();
        };
        let now = usage_time();
        let mut usage = Self::default();
        for (key, count, last) in stored.counts.into_iter().take(Self::MAX_COUNTS) {
            if count > 0 && key.persistent() && !usage.counts.iter().any(|(old, _, _)| *old == key)
            {
                usage.counts.push((key, count, last.min(now)));
            }
        }
        for key in stored.recent.into_iter().take(Self::MAX_RECENT) {
            if usage.counts.iter().any(|(old, _, _)| *old == key) && !usage.recent.contains(&key) {
                usage.recent.push(key);
            }
        }
        usage
    }

    pub(crate) fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(
            storage,
            Self::STORAGE_KEY,
            &StoredUsage {
                recent: self
                    .recent
                    .iter()
                    .filter(|key| !matches!(key, UsageKey::Track(..)))
                    .collect(),
                counts: self
                    .counts
                    .iter()
                    .filter(|(key, ..)| !matches!(key, UsageKey::Track(..)))
                    .map(|(key, count, time)| (key, *count, *time))
                    .collect(),
            },
        );
    }

    pub(crate) fn record(&mut self, key: UsageKey, from_palette: bool) {
        let count = self
            .counts
            .iter()
            .position(|(old, _, _)| *old == key)
            .map_or(1, |index| self.counts.remove(index).1.saturating_add(1));
        if from_palette {
            self.recent.retain(|other| *other != key);
            self.recent.insert(0, key.clone());
            self.recent.truncate(Self::MAX_RECENT);
        }
        self.counts.insert(0, (key, count, usage_time()));
        if self.counts.len() > Self::MAX_COUNTS {
            let now = usage_time();
            self.counts.sort_by(|a, b| {
                Self::weight(b.1, b.2, now).total_cmp(&Self::weight(a.1, a.2, now))
            });
            self.counts
                .truncate(self.counts.len() - Self::MAX_COUNTS / 4);
        }
    }

    fn score(&self, key: Option<&UsageKey>) -> f32 {
        self.counts
            .iter()
            .find(|(old, _, _)| Some(old) == key)
            .map_or(0.0, |(_, count, last)| {
                Self::weight(*count, *last, usage_time())
            })
    }

    fn weight(count: u32, last: u64, now: u64) -> f32 {
        let weeks = now.saturating_sub(last) as f32 / 604_800.0;
        ((1.0 + count as f32).log2() / 4.0).min(1.0) * 0.5_f32.powf(weeks)
    }
}

pub(crate) fn browser_usage(commands: &[ndms_session::Command]) -> Option<UsageKey> {
    use ndms_session::Command;
    if let Some((id, name, patch)) = commands.iter().find_map(|command| match command {
        Command::ApplyDevicePreset {
            tag: Some((id, name)),
            patch,
            ..
        } => Some((id, name, patch)),
        _ => None,
    }) {
        if id.is_empty() && ndms_session::preset::valid_preset_name(name) {
            return Some(UsageKey::User(UserPresetId::new(
                patch.kind,
                patch.builtin_kind,
                name,
            )));
        }
        return ndms_session::preset::browser_factory_catalog()
            .find(|preset| preset.id == *id)
            .map(|preset| UsageKey::Factory(Cow::Borrowed(&preset.id)));
    }
    // A recent entry names an instrument, not the SoundFont it plays (MainWindow.Recent.cs:35).
    if commands
        .iter()
        .any(|command| matches!(command, Command::LoadFactoryMosaicPreset { .. }))
    {
        return None;
    }
    commands.iter().find_map(|command| match command {
        Command::InsertNamedHostedPlugin { plugin_id, .. } => Some(UsageKey::Plugin(*plugin_id)),
        Command::InsertDevice {
            kind, builtin_kind, ..
        } => Some(UsageKey::Builtin(*kind, *builtin_kind)),
        Command::ReplaceBuiltinInstrument { kind, .. } => {
            Some(UsageKey::Builtin(DeviceKind::Instrument, *kind as i32))
        }
        _ => None,
    })
}

#[derive(Clone, Copy)]
pub(crate) struct ModularTarget {
    pub(crate) track: Option<TrackId>,
    pub(crate) position: Option<egui::Pos2>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Suggestions {
    /// The part of the window that the palette was opened from.
    Effects(&'static str),
    Session,
    Piano,
    Browser,
    Arrangement,
    NoTrack,
    Other,
}

enum PaletteOrigin {
    Current,
    Detached(devices::Target, DetachedOrigin),
    Modular(ModularTarget),
}

pub(crate) enum DetachedOrigin {
    Clip,
    Chain,
    Mixer,
    Device,
}

pub(crate) const MODULAR_NODES: [(&str, &str); 7] = [
    ("LFO", "oscillator wobble modulation"),
    (
        "Envelope Follower",
        "env peak controller ducking loudness level modulation",
    ),
    (
        "MIDI → CV",
        "midi cv velocity note pitch converter modulation",
    ),
    ("ADSR", "attack decay sustain release envelope modulation"),
    ("Macro", "macro knob control modulation"),
    ("Math", "add multiply mixer attenuverter modulation"),
    ("Scope", "oscilloscope monitor modulation"),
];

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PaletteCommand {
    Envelope(EnvelopeCommand),
    Standard(Shortcut),
}

pub(crate) struct Contents<'a> {
    heading: &'a str,
    can_edit: bool,
    can_insert: bool,
    plugins: Vec<devices::Entry>,
    user_presets: Vec<devices::Entry>,
    marks: HashMap<String, (bool, semantic::Terms)>,
    tools: Vec<PaletteTool>,
    commands: Vec<ResultItem<'a>>,
    roll: Option<(Stamp, ClipId)>,
}

#[derive(Clone)]
enum ResultItem<'a> {
    Command {
        command: PaletteCommand,
        name: &'a str,
        category: &'a str,
        aliases: &'static str,
        enabled: bool,
        disabled_reason: Option<&'a str>,
        shortcut: String,
    },
    Transform {
        name: &'static str,
        description: &'static str,
        target: Option<(Stamp, ClipId)>,
    },
    Track {
        id: Option<TrackId>,
        name: &'a str,
        kind: &'static str,
    },
    Node {
        kind: u8,
        enabled: bool,
    },
    Tool(&'a PaletteTool),
    Device(&'a devices::Entry),
}

impl ResultItem<'_> {
    fn text(&self) -> (&str, &str, &str) {
        match self {
            Self::Command {
                name,
                aliases,
                category,
                ..
            } => (name, aliases, category),
            Self::Transform {
                name, description, ..
            } => (name, description, "Piano roll · Transform"),
            // Search words from PaletteProviders.cs 41-66.
            Self::Track { id, name, kind } => {
                let words = match *kind {
                    _ if id.is_none() => "Track master main output",
                    "Return" => "Track return send bus aux",
                    "Group" => "Track group folder",
                    "MIDI" => "Track midi instrument",
                    _ => "Track audio",
                };
                (name, words, kind)
            }
            Self::Node { kind, .. } => {
                let (name, aliases) = MODULAR_NODES[usize::from(*kind)];
                (name, aliases, "Modular")
            }
            Self::Device(device) => (&device.name, "", device.category()),
            Self::Tool(tool) => (
                &tool.title,
                &tool.declaration.description,
                "Your tools · Script",
            ),
        }
    }

    fn usage_key(&self, generation: u64) -> Option<UsageKey> {
        match self {
            Self::Track { id, .. } => Some(UsageKey::Track(generation, *id)),
            Self::Node { kind, .. } => Some(UsageKey::Modular(*kind)),
            Self::Command { command, .. } => Some(UsageKey::Command(*command)),
            Self::Device(entry) => Some(entry.usage_key()),
            _ => None,
        }
    }

    fn score(
        &self,
        query: &str,
        semantic: &semantic::Query,
        tags: semantic::Terms,
    ) -> Option<semantic::Match> {
        if let Self::Device(device) = self {
            return device.score(semantic, tags);
        }
        let (name, description, category) = self.text();
        let search = match self {
            Self::Command {
                command: PaletteCommand::Standard(id),
                ..
            } => {
                let (english, code) = id.info().map_or((name, ""), |item| (item.1, item.3));
                if !query.is_empty()
                    && (query.eq_ignore_ascii_case(code) || query.eq_ignore_ascii_case(english))
                {
                    return Some(semantic::Match::lexical(0));
                }
                format!("{name} {english} {code} {description} {category}")
            }
            Self::Tool(tool) => format!(
                "{name} {description} {category} {} {}",
                tool.declaration.name,
                tool.declaration.mcp_name(),
            ),
            _ => format!("{name} {description} {category}"),
        }
        .to_lowercase();
        if matches!(self, Self::Track { .. } | Self::Node { .. }) {
            devices::score(query, &name.to_lowercase(), &search)
        } else if query == name.to_lowercase() {
            Some(0)
        } else {
            query
                .split_whitespace()
                .all(|word| search.contains(word))
                .then_some(1)
                .or_else(|| {
                    devices::score(query, &name.to_lowercase(), &search).map(|score| score.max(3))
                })
        }
        .map(semantic::Match::lexical)
    }

    fn enabled(&self) -> bool {
        !matches!(
            self,
            Self::Transform { target: None, .. }
                | Self::Command { enabled: false, .. }
                | Self::Node { enabled: false, .. }
        )
    }
}

fn alternate_layout(query: &str) -> String {
    const RU: &str = "йцукенгшщзхъфывапролджэячсмитьбюё";
    const EN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
    let (from, to) = if query.chars().any(|ch| matches!(ch, 'а'..='я' | 'ё')) {
        (RU, EN)
    } else {
        (EN, RU)
    };
    query
        .chars()
        .map(|ch| {
            from.chars()
                .zip(to.chars())
                .find_map(|(key, mapped)| (key == ch).then_some(mapped))
                .unwrap_or(ch)
        })
        .collect()
}

fn split_prefix(query: &str) -> (Option<char>, &str) {
    let query = query.trim();
    let prefix = query
        .chars()
        .next()
        .filter(|ch| matches!(ch, '>' | '@' | '+' | '#' | '~'));
    (
        prefix,
        if prefix.is_some() {
            query[1..].trim()
        } else {
            query
        },
    )
}

fn modular_track(workspace: &Workspace, target: ModularTarget) -> Result<TrackId, &'static str> {
    let track = target.track.ok_or("Select a track in Modular.")?;
    if track == TrackId::MASTER {
        return Ok(track);
    }
    let row = workspace
        .session
        .track_index(track)
        .ok_or("The original track was removed.")?;
    let track_data = &workspace.session.document().manifest()["tracks"][row];
    if !track_data["frozenState"].is_null() && track_data["frozenState"] != "" {
        return Err("The target track is frozen.");
    }
    Ok(track)
}

pub(crate) fn device_chain_has_focus(ctx: &Context, bounds: Option<egui::Rect>) -> bool {
    let Some(focus) = ctx.memory(|memory| memory.focused()) else {
        return false;
    };
    ctx.data(|data| data.get_temp::<Id>(Id::new("palette-chain-focus"))) == Some(focus)
        || bounds.is_some_and(|bounds| {
            ctx.read_response(focus).is_some_and(|response| {
                response.interact_rect.is_positive() && bounds.intersects(response.interact_rect)
            })
        })
}

fn input_focused(input: &egui::InputState) -> bool {
    input.focused
        && input.viewport().minimized != Some(true)
        && !input.events.contains(&egui::Event::WindowFocused(false))
}

type PaletteKeys = [Option<egui::KeyboardShortcut>; 2];

pub(crate) fn shortcut(ctx: &Context, keys: PaletteKeys) -> bool {
    // A key that types something stays with a text field.
    let typing = crate::focused_text(ctx).is_some();
    ctx.input_mut(|input| {
        if !input_focused(input) {
            return false;
        }
        let mut pressed = false;
        take_presses(input, |key, modifiers, repeat| {
            let ours = keys
                .iter()
                .flatten()
                .any(|&key_| (!typing || is_chord(key_)) && is_pressed(key_, key, modifiers));
            pressed |= ours && !repeat;
            ours
        });
        pressed
    })
}

impl Desktop {
    pub(crate) fn palette_available(&self) -> bool {
        !self.settings.is_open() && self.palette_host_available(egui::ViewportId::ROOT)
    }

    pub(crate) fn palette_host_available(&self, host: egui::ViewportId) -> bool {
        self.workspace.is_some()
            && !self.show_welcome
            && !self.strata_busy()
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && (!self.settings.is_open()
                || host == egui::ViewportId::ROOT && !self.settings.editing_shortcut())
            && !self.exit_approved
    }

    /// Keeps the palette open and shows why a device could not be inserted.
    fn palette_edit_waits_for_recording(&mut self) -> bool {
        let busy = self.recording.busy();
        if busy && let Some(palette) = &mut self.palette {
            let language = self.settings.current.ui_language();
            palette.device_notice = Some(language.text(crate::FINISH_RECORDING).into());
        }
        busy
    }

    pub(crate) fn run_palette_command(
        &mut self,
        command: Shortcut,
        stamp: Stamp,
        host: egui::ViewportId,
        ctx: &Context,
    ) {
        if self.settings.is_open() && command.settings_page().is_none()
            || host != self.palette_host
            || self.palette.is_some()
            || !ctx.input_for(host, |input| {
                input_focused(input) && !input.viewport().close_requested()
            })
            || !self.palette_host_available(host)
            || host == egui::ViewportId::ROOT && (self.ime_active || self.ime_input)
        {
            return;
        }
        if self
            .workspace
            .as_ref()
            .is_some_and(|ws| ws.session.stamp() == stamp)
            && let Ok(action) = self.envelope_edit(command).map_or_else(
                || self.command_action(command, ctx, host),
                |(target, edit)| Ok(Action::AudioEnvelopeCommand(target, edit)),
            )
        {
            self.palette_usage
                .record(UsageKey::Command(PaletteCommand::Standard(command)), true);
            self.dispatch(action, ctx);
        }
    }

    pub(crate) fn open_palette_settings(
        &mut self,
        page: crate::settings::Page,
        host: egui::ViewportId,
        ctx: &Context,
    ) {
        if self.palette.is_some()
            || host != egui::ViewportId::ROOT && host != self.palette_host
            || !ctx.input_for(host, input_focused)
            || !self.palette_host_available(host)
        {
            return;
        }
        match page {
            crate::settings::Page::Updates if self.can_open_updates() => {
                self.settings.open_updates(ctx, false)
            }
            crate::settings::Page::Updates => return,
            _ => self.settings.open_page(page),
        }
        if host != egui::ViewportId::ROOT {
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub(crate) fn review_assistant_tool(&mut self, ctx: &Context, tool: PaletteTool) {
        if self.palette.is_none() && self.palette_available() && !self.recording.busy() {
            self.toggle_palette(ctx);
            if let Some(palette) = &mut self.palette {
                palette.form = Some(Form::new(tool));
            }
        }
    }

    pub(crate) fn toggle_palette(&mut self, ctx: &Context) {
        self.toggle_palette_from(ctx, PaletteOrigin::Current);
    }

    pub(crate) fn toggle_palette_detached(
        &mut self,
        ctx: &Context,
        track: Option<TrackId>,
        origin: DetachedOrigin,
    ) {
        let from_chain = matches!(origin, DetachedOrigin::Chain);
        self.toggle_palette_from(
            ctx,
            PaletteOrigin::Detached(
                devices::Target {
                    track,
                    anchor: track.filter(|_| from_chain).and_then(|track| {
                        let workspace = self.workspace.as_ref()?;
                        self.device_editor.palette_anchor(&workspace.session, track)
                    }),
                },
                origin,
            ),
        );
    }

    pub(crate) fn toggle_palette_modular_window(&mut self, ctx: &Context, target: ModularTarget) {
        let opening = self.palette.is_none();
        self.toggle_palette_from(ctx, PaletteOrigin::Modular(target));
        if opening && self.palette.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    fn toggle_palette_from(&mut self, ctx: &Context, origin: PaletteOrigin) {
        self.toggle_palette_at(
            ctx,
            origin,
            ctx.viewport_id(),
            ctx.memory(|memory| memory.focused()),
        );
    }

    pub(crate) fn toggle_device_palette(
        &mut self,
        ctx: &Context,
        host: egui::ViewportId,
        track: TrackId,
        focus: Option<Id>,
    ) {
        let target = devices::Target {
            track: Some(track),
            anchor: None,
        };
        self.toggle_palette_at(
            ctx,
            PaletteOrigin::Detached(target, DetachedOrigin::Device),
            host,
            focus,
        );
    }

    fn toggle_palette_at(
        &mut self,
        ctx: &Context,
        origin: PaletteOrigin,
        host: egui::ViewportId,
        focus: Option<Id>,
    ) {
        if self.palette.take().is_some() {
            if self.palette_host == ctx.viewport_id()
                && let Some(id) = self.palette_return_focus
            {
                ctx.memory_mut(|memory| memory.request_focus(id));
            }
        } else if self.palette_host_available(host)
            && let Some(workspace) = &self.workspace
        {
            self.palette_host = host;
            self.palette_return_focus = focus;
            let from_clip = matches!(origin, PaletteOrigin::Detached(_, DetachedOrigin::Clip));
            let (target, modular, suggest_effects) = match origin {
                PaletteOrigin::Current => {
                    let (target, from_chain) = devices::Target::snapshot(self, ctx, workspace);
                    let modular =
                        (self.view == crate::View::Modular && !from_chain).then(|| ModularTarget {
                            track: workspace.modular_track(),
                            position: self.studio.palette_canvas_position(
                                ctx,
                                workspace.session.stamp(),
                                workspace.modular_track(),
                            ),
                        });
                    (target, modular, from_chain.then_some("Devices"))
                }
                PaletteOrigin::Detached(target, origin) => {
                    let origin = match origin {
                        DetachedOrigin::Clip => None,
                        DetachedOrigin::Chain => Some("Devices"),
                        DetachedOrigin::Mixer => Some("Mixer"),
                        DetachedOrigin::Device => Some("Device window"),
                    };
                    (target, None, origin)
                }
                PaletteOrigin::Modular(target) => (
                    devices::Target {
                        track: target.track.filter(|track| *track != TrackId::MASTER),
                        anchor: None,
                    },
                    Some(target),
                    None,
                ),
            };
            let envelope = self.envelope_context().map(|context| context.target);
            let suggestions = if self.settings.is_open() || modular.is_some() {
                Suggestions::Other
            } else if let Some(origin) = suggest_effects {
                Suggestions::Effects(origin)
            } else if !from_clip && self.browser_visible && self.browser.files_have_focus(ctx) {
                Suggestions::Browser
            } else if from_clip
                || self
                    .grid_target(ctx, host)
                    .is_some_and(|(target, _)| target == crate::edit_grid::GridTarget::Clip)
            {
                Suggestions::Piano
            } else if self.view == View::Session {
                Suggestions::Session
            } else if target.track.is_some() {
                Suggestions::Arrangement
            } else {
                Suggestions::NoTrack
            };
            self.palette = Some(Palette::new(
                workspace,
                self.roll_target(),
                target,
                modular,
                envelope,
                self.settings.is_open(),
                suggestions,
            ));
        }
        ctx.request_repaint_of(self.palette_host);
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub(crate) fn forget_palette_host(&mut self) {
        self.palette = None;
        self.palette_return_focus = None;
        if self
            .palette_undo
            .as_ref()
            .is_some_and(|notice| notice.viewport == self.palette_host)
        {
            self.palette_undo = None;
        }
        self.palette_host = egui::ViewportId::ROOT;
    }

    pub(crate) fn show_palette(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        self.show_palette_with_ime(ctx, actions, self.ime_active || self.ime_input);
    }

    pub(crate) fn show_palette_with_ime(
        &mut self,
        ctx: &Context,
        actions: &mut Vec<Action>,
        ime: bool,
    ) {
        if self.palette_host != ctx.viewport_id() {
            return;
        }
        if self.palette.is_none() {
            restore_focus(
                ctx,
                self.palette_return_focus.take(),
                self.palette_host_available(self.palette_host),
            );
            return;
        }
        if !self.palette_host_available(self.palette_host)
            || self
                .palette
                .as_ref()
                .is_some_and(|p| p.settings_only != self.settings.is_open())
        {
            self.toggle_palette(ctx);
            return;
        }
        let translation = self.settings.preview().translation();
        self.browser.pack_presets(ctx);
        let contents = self.palette_contents(ctx, &translation);
        let palette = self.palette.as_mut().unwrap();
        let workspace = self.workspace.as_ref().unwrap();
        if let Some(action) = contents.show(ctx, workspace, palette, &mut self.palette_usage, ime) {
            self.finish_palette_action(ctx, action, actions);
        }
    }

    pub(crate) fn finish_palette_action(
        &mut self,
        ctx: &Context,
        action: Action,
        actions: &mut Vec<Action>,
    ) {
        if !matches!(
            action,
            Action::InsertPaletteItem(_) | Action::AddPaletteModulator(..)
        ) {
            self.toggle_palette(ctx);
        }
        if !matches!(action, Action::TogglePalette) {
            actions.push(action);
        }
    }

    // Collect the catalog before the device editor borrows the window for its controls.
    pub(crate) fn palette_contents<'a>(
        &self,
        ctx: &Context,
        translation: &'a crate::settings::Translation,
    ) -> Contents<'a> {
        let settings_only = self.settings.is_open();
        let can_edit = !settings_only;
        let can_insert = can_edit && !self.device_window_blocked();
        let tr = |label: &'static str| translation.text(label);
        let workspace = self.workspace.as_ref().expect("palette requires a project");
        let plugins: Vec<_> = if can_insert {
            self.device_editor
                .browser_plugin_catalog(workspace.session.stamp().generation)
                .iter()
                .filter(|item| self.settings.current.plugin_visibility.enabled(item.id))
                .filter_map(devices::plugin_entry)
                .collect()
        } else {
            Vec::new()
        };
        let user_presets = if can_insert {
            devices::user_presets(&self.browser, &plugins)
        } else {
            Vec::new()
        };
        let envelope = self.envelope_context().filter(|context| {
            self.palette
                .as_ref()
                .and_then(|palette| palette.envelope_target)
                == Some(context.target)
        });
        let standard_item = |(command, name, category, _, aliases): commands::Item| {
            let disabled_reason = self
                .envelope_edit(command)
                .map_or_else(
                    || self.command_action(command, ctx, self.palette_host),
                    |(target, edit)| Ok(Action::AudioEnvelopeCommand(target, edit)),
                )
                .err()
                .map(tr);
            ResultItem::Command {
                command: PaletteCommand::Standard(command),
                category: tr(category),
                name: tr(name),
                aliases,
                enabled: disabled_reason.is_none(),
                disabled_reason,
                shortcut: self.settings.current.label(ctx, command),
            }
        };
        let standard_commands = commands::CATALOG.iter().copied().map(standard_item);
        let session_commands = SessionStep::ALL.map(|(_, shortcut, name, aliases)| {
            standard_item((shortcut, name, "Session", "", aliases))
        });
        let envelope_commands =
            EnvelopeCommand::ALL.map(|(command, name, aliases)| ResultItem::Command {
                command: PaletteCommand::Envelope(command),
                category: tr("Audio envelope"),
                name: tr(name),
                aliases,
                enabled: can_edit && envelope.is_some_and(|context| context.can(command)),
                disabled_reason: None,
                shortcut: self
                    .settings
                    .current
                    .label(ctx, Shortcut::envelope(command)),
            });
        let tools = if can_edit {
            self.scripts.palette_tools(&workspace.session)
        } else {
            Vec::new()
        };
        Contents {
            heading: tr("Command palette"),
            can_edit,
            can_insert,
            plugins,
            user_presets,
            marks: self
                .browser
                .palette_marks()
                .map(|(key, favorite, tags)| {
                    let terms = semantic::tag_terms(tags.into_iter());
                    (key.to_owned(), (favorite, terms))
                })
                .collect(),
            tools,
            roll: self.roll_target(),
            commands: standard_commands
                .chain(session_commands)
                .chain(envelope_commands)
                .filter(|item| {
                    !settings_only
                        || matches!(
                            item,
                            ResultItem::Command {
                                command: PaletteCommand::Standard(command),
                                ..
                            } if command.settings_page().is_some()
                        )
                })
                .collect(),
        }
    }

    pub(crate) fn navigate_palette_track(
        &mut self,
        generation: u64,
        track: Option<TrackId>,
        devices: bool,
        ctx: &Context,
    ) {
        if !self.palette_available() || !ctx.input_for(self.palette_host, input_focused) {
            return;
        }
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        if workspace.session.stamp().generation != generation {
            return;
        }
        if let Some(track) = track {
            if workspace.song.track(track).is_none() {
                return;
            }
            workspace.arrangement.select_added_track(track);
        } else {
            workspace.arrangement.select_master();
        }
        // The view stays, and Master always opens its devices (MainWindow.Palette.cs 225-233).
        if devices || track.is_none() {
            self.show_devices_detail();
        }
        self.palette_usage
            .record(UsageKey::Track(generation, track), true);
        ctx.request_repaint();
    }

    pub(crate) fn add_palette_modulator(
        &mut self,
        stamp: Stamp,
        track: TrackId,
        kind: u8,
        keep_open: bool,
        ctx: &Context,
    ) {
        let Some(palette) = &self.palette else { return };
        let Some(target) = palette.modular else {
            return;
        };
        if !self.palette_available()
            || self.view != crate::View::Modular
            || self.ime_active
            || self.ime_input
            || !ctx.input(|input| input.focused)
            || egui::Popup::is_any_open(ctx)
            || target.track != Some(track)
            || self.palette_edit_waits_for_recording()
            || self.device_editing_blocked()
        {
            return;
        }
        let Some((name, _)) = MODULAR_NODES.get(usize::from(kind)) else {
            return;
        };
        let mut id = None;
        self.edit(ctx, |session| {
            id = Some(session.add_modulator(stamp, track, kind)?);
            Ok(session.stamp())
        });
        let Some(id) = id else { return };
        let workspace = self.workspace.as_mut().unwrap();
        if track == TrackId::MASTER {
            workspace.arrangement.select_master();
        } else {
            workspace.arrangement.select(track);
        }
        self.studio
            .reveal_palette_modulator(track, id, target.position);
        self.palette_usage.record(UsageKey::Modular(kind), true);
        self.palette_undo = Some(UndoNotice {
            viewport: self.palette_host,
            stamp: workspace.session.stamp(),
            message: format!("Added {name}"),
            expires: ctx.input(|input| input.time) + 5.0,
        });
        if keep_open {
            self.palette.as_mut().unwrap().focus_search = true;
        } else {
            self.toggle_palette(ctx);
        }
        ctx.request_repaint();
    }

    fn envelope_context(&self) -> Option<EnvelopeContext> {
        let workspace = self.workspace.as_ref()?;
        if !self.editor_visible && !workspace.editor.is_floating() {
            return None;
        }
        let current = match self.view {
            crate::View::Arrangement => {
                let selection = workspace.arrangement.selection?;
                let audio = workspace.session.clip_id(
                    selection.track,
                    ndms_session::ClipKind::Audio,
                    selection.clip?,
                );
                let midi = || {
                    Editor::palette_target(&workspace.session, &workspace.song, Some(selection))
                        .map(|clip| workspace.editor.roll_clip(clip))
                };
                audio.or_else(midi)?
            }
            crate::View::Session => {
                let (track, scene) = self.studio.selected_clip_slot(&workspace.session)?;
                workspace.session.session_clip_id(track, scene)?
            }
            _ => return None,
        };
        workspace
            .editor
            .envelope_context(workspace.session.stamp())
            .filter(|context| context.target.clip == current)
    }

    /// The envelope command behind an Edit command of the window, when the envelope had the
    /// keyboard before the palette took it (EnvelopeKeys.Run).
    fn envelope_edit(&self, id: Shortcut) -> Option<(EnvelopeTarget, EnvelopeCommand)> {
        let command = match id {
            Shortcut::EditSelectAll => EnvelopeCommand::SelectAll,
            Shortcut::EditCut => EnvelopeCommand::Cut,
            Shortcut::EditCopy => EnvelopeCommand::Copy,
            Shortcut::EditPaste => EnvelopeCommand::Paste,
            Shortcut::EditDuplicate => EnvelopeCommand::Duplicate,
            Shortcut::EditDelete => EnvelopeCommand::Delete,
            _ => return None,
        };
        let context = self.envelope_context()?;
        (self.palette_return_focus == Some(context.widget)).then_some((context.target, command))
    }

    pub(crate) fn open_envelope_command(
        &mut self,
        target: EnvelopeTarget,
        command: EnvelopeCommand,
        ctx: &Context,
    ) {
        if self.palette_available()
            && !self.waits_for_recording()
            && self
                .envelope_context()
                .is_some_and(|context| context.target == target && context.can(command))
            && let Some(workspace) = &mut self.workspace
        {
            workspace.editor.queue_envelope_command(target, command);
            ctx.request_repaint();
        }
    }

    pub(crate) fn open_palette_transform(
        &mut self,
        stamp: Stamp,
        clip: ClipId,
        name: &'static str,
        ctx: &Context,
    ) {
        if self.palette_available()
            && !self.waits_for_recording()
            && self.roll_target() == Some((stamp, clip))
            && let Some(workspace) = &mut self.workspace
        {
            workspace.editor.queue_palette_transform(stamp, clip, name);
            self.show_roll_clip(ctx);
        }
    }

    /// The clip that the clip editor shows in this view (MainWindow.Commands.cs 172-181).
    pub(crate) fn roll_clip(&self) -> Option<RollClip> {
        let workspace = self.workspace.as_ref()?;
        if self.view == View::Session {
            let (track, scene) = self.studio.selected_clip_slot(&workspace.session)?;
            return Some(RollClip::Session(track, scene));
        }
        self.docked_clip().map(RollClip::Arrangement)
    }

    /// That clip, if it holds notes.
    pub(crate) fn roll_target(&self) -> Option<(Stamp, ClipId)> {
        let workspace = self.workspace.as_ref()?;
        let clip = self.roll_clip()?.id(&workspace.session, &workspace.song)?;
        Some((workspace.session.stamp(), clip))
    }

    pub(crate) fn show_roll_clip(&mut self, ctx: &Context) {
        if self.view != View::Session {
            self.show_selection_detail(crate::arrangement::SelectionDetail::Open, ctx);
            return;
        }
        self.editor_visible = true;
        self.devices_detail_visible = false;
        if let Some(workspace) = &mut self.workspace {
            workspace.editor.select_detail_tab(false);
        }
        ctx.request_repaint();
    }
}

pub(crate) fn restore_focus(ctx: &Context, id: Option<Id>, available: bool) {
    // The previous modal layer can still reject widget focus during the closing frame.
    if let Some(id) = id
        && available
        && ctx
            .read_response(id)
            .is_some_and(|response| response.enabled())
    {
        ctx.memory_mut(|memory| memory.request_focus(id));
    }
}

impl Contents<'_> {
    pub(crate) fn show(
        &self,
        ctx: &Context,
        workspace: &Workspace,
        palette: &mut Palette,
        usage: &mut Usage,
        ime: bool,
    ) -> Option<Action> {
        if workspace.session.stamp().generation != palette.generation {
            return Some(Action::TogglePalette);
        }
        if !self.can_insert && palette.replacement.take().is_some() {
            palette.focus_search = true;
        }
        if !self.can_edit && palette.form.take().is_some() {
            palette.focus_search = true;
        }
        let modal = theme::palette::modal(ctx).show(ctx, |ui| {
            let width = (ui.ctx().content_rect().width() - 36.0).clamp(0.0, 640.0);
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.y = 5.0;
            ui.label(theme::strong(self.heading, 14.0));
            if let Some((question, _)) = &palette.replacement {
                ui.label(question);
                ui.horizontal(|ui| {
                    let focused = ctx.input(input_focused);
                    let cancel = ui.add_enabled(focused, egui::Button::new(loc("Cancel")));
                    let replace =
                        ui.add_enabled(focused && !ime, egui::Button::new(loc("Replace")));
                    if cancel.clicked() && (!ime || cancel.clicked_by(egui::PointerButton::Primary))
                    {
                        palette.replacement = None;
                        palette.focus_search = true;
                    } else if replace.clicked() {
                        let (_, insert) = palette.replacement.take()?;
                        palette.focus_search = true;
                        return Some(Action::InsertPaletteItem(insert));
                    }
                    None
                })
                .inner
            } else if let Some(form) = &mut palette.form {
                let current = self.tools.iter().find(|tool| **tool == form.tool);
                let outcome = form.show(ui, current, workspace);
                if matches!(outcome, FormOutcome::Cancel) {
                    palette.form = None;
                    palette.focus_search = true;
                }
                if let FormOutcome::Run(action) = outcome {
                    return Some(Action::RunPaletteTool(*action));
                }
                None
            } else {
                palette.search(ui, self, workspace, usage, ime)
            }
        });
        if ime {
            // Immediate viewports filter IME keys after egui's focus pass.
            ctx.memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.set_focus_lock_filter(
                        id,
                        egui::EventFilter {
                            escape: true,
                            tab: true,
                            horizontal_arrows: true,
                            vertical_arrows: true,
                        },
                    );
                }
            });
        }
        if ime || !ctx.input(input_focused) {
            return None;
        }
        if modal.inner.is_some() {
            return modal.inner;
        }
        if modal.backdrop_response.clicked() {
            return Some(Action::TogglePalette);
        }
        if modal.should_close() {
            if palette.replacement.take().is_some() || palette.form.take().is_some() {
                palette.focus_search = true;
                ctx.request_repaint();
            } else {
                return Some(Action::TogglePalette);
            }
        }
        None
    }
}

impl Palette {
    fn new(
        workspace: &Workspace,
        target: Option<(Stamp, ClipId)>,
        device_target: devices::Target,
        modular: Option<ModularTarget>,
        envelope_target: Option<EnvelopeTarget>,
        settings_only: bool,
        suggestions: Suggestions,
    ) -> Self {
        Self {
            settings_only,
            suggestions,
            generation: workspace.session.stamp().generation,
            target,
            envelope_target,
            query: String::new(),
            index: 0,
            selected_tool: None,
            selected_device: None,
            selected_navigation: None,
            modular,
            device_target,
            device_notice: None,
            replacement: None,
            focus_search: true,
            form: None,
        }
    }

    fn search(
        &mut self,
        ui: &mut Ui,
        contents: &Contents<'_>,
        project: &Workspace,
        usage: &mut Usage,
        ime: bool,
    ) -> Option<Action> {
        let workspace = contents.can_edit.then_some(project);
        let device_entries = contents.can_insert.then_some((
            contents.plugins.as_slice(),
            contents.user_presets.as_slice(),
        ));
        let commands = contents.commands.iter().cloned();
        let tools = &contents.tools;
        let (movement, enter, enter_press, apply_mode, mode, tab) = ui.input_mut(|input| {
            if ime {
                return (0, false, false, None, devices::Mode::default(), None);
            }
            let enter_modifiers = input.events.iter().find_map(|event| match event {
                egui::Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if !modifiers.ctrl || modifiers.command => Some(*modifiers),
                _ => None,
            });
            if let Some(modifiers) = enter_modifiers.filter(|modifiers| !modifiers.is_none()) {
                input.consume_key(modifiers, Key::Enter);
            }
            (
                search::movement(input),
                input.consume_key(Modifiers::NONE, Key::Enter),
                enter_modifiers == Some(Modifiers::NONE),
                enter_modifiers.map(devices::Mode::from),
                devices::Mode::from(enter_modifiers.unwrap_or(input.modifiers)),
                if input.consume_key(Modifiers::SHIFT, Key::Tab) {
                    Some(-1)
                } else if input.consume_key(Modifiers::NONE, Key::Tab) {
                    Some(1)
                } else {
                    None
                },
            )
        });
        let query_changed = self.search_field(ui, tab, ime);
        if query_changed {
            self.index = 0;
            self.selected_tool = None;
            self.selected_device = None;
            self.selected_navigation = None;
            self.device_notice = None;
        }
        if let Some(notice) = &self.device_notice {
            ui.label(notice);
        }
        let query = self.query.to_lowercase();
        let (prefix, query) = split_prefix(&query);
        let empty = query.is_empty() && prefix.is_none();
        let corrected = semantic::alternate_terms(query).unwrap_or_else(|| alternate_layout(query));
        let meaning = semantic::Query::new(query);
        let alternate_meaning = (corrected != query).then(|| semantic::Query::new(&corrected));
        let target = self
            .target
            .filter(|target| workspace.is_some() && Some(*target) == contents.roll);
        let tracks = workspace.into_iter().flat_map(|workspace| {
            workspace
                .song
                .tracks
                .iter()
                .map(|track| ResultItem::Track {
                    id: Some(track.id),
                    name: &track.title,
                    kind: track.kind,
                })
                .chain(std::iter::once(ResultItem::Track {
                    id: None,
                    name: "Master",
                    kind: "Track",
                }))
        });
        let modular = self
            .modular
            .and_then(|target| workspace.map(|ws| modular_track(ws, target)));
        let nodes = modular.into_iter().flat_map(|target| {
            (0..MODULAR_NODES.len() as u8).map(move |kind| ResultItem::Node {
                kind,
                enabled: target.is_ok() && device_entries.is_some(),
            })
        });
        let devices = device_entries.into_iter().flat_map(|(plugins, user)| {
            devices::entries(prefix, plugins, user).map(ResultItem::Device)
        });
        let items = tools
            .iter()
            .map(ResultItem::Tool)
            .chain(
                workspace
                    .into_iter()
                    .flat_map(|_| Editor::palette_transforms())
                    .filter(|(name, _)| *name != "Randomize")
                    .map(|(name, description)| ResultItem::Transform {
                        name,
                        description,
                        target,
                    }),
            )
            .chain(commands.filter(|item| workspace.is_some() || item.enabled()))
            .chain(tracks)
            .chain(nodes)
            .chain(devices);
        let mut hits: Vec<_> = items
            .filter_map(|item| {
                let in_filter = match &item {
                    ResultItem::Track { .. } => matches!(prefix, None | Some('@')),
                    ResultItem::Node { .. } => matches!(prefix, None | Some('~')),
                    ResultItem::Device(_) => matches!(prefix, None | Some('+' | '#')),
                    _ => matches!(prefix, None | Some('>')),
                };
                if !in_filter {
                    return None;
                }
                let key = item.usage_key(self.generation);
                let group = if empty {
                    self.initial_group(&item, key.as_ref(), usage)?
                } else {
                    search::Group::Results
                };
                if empty && !self.settings_only && group >= search::Group::Results {
                    return None;
                }
                // PaletteSearch.cs:385: an empty `>` command list hides unavailable actions.
                if query.is_empty() && prefix == Some('>') && !item.enabled() {
                    return None;
                }
                let (favorite, tags) = match &item {
                    ResultItem::Device(entry) if !contents.marks.is_empty() => entry
                        .browser_key()
                        .and_then(|key| contents.marks.get(&key).copied())
                        .unwrap_or_default(),
                    _ => Default::default(),
                };
                let direct = item.score(query, &meaning, tags);
                let alternate = alternate_meaning.as_ref().and_then(|meaning| {
                    let mut hit = item.score(&corrected, meaning, tags)?;
                    hit.rank += 1;
                    Some(hit)
                });
                let layout_won =
                    alternate.is_some_and(|alt| direct.is_none_or(|hit| alt.rank < hit.rank));
                let hit = if layout_won { alternate? } else { direct? };
                // The weights of PaletteSearch.cs 19-20.
                let weight = 0.3 * usage.score(key.as_ref()) + if favorite { 0.2 } else { 0.0 };
                Some(search::Hit {
                    group,
                    found: hit,
                    weight,
                    layout: layout_won,
                    item,
                })
            })
            .collect();
        let by_kind = prefix.is_none() && !empty && !self.settings_only;
        let headings = search::arrange(&mut hits, by_kind, self.origin());
        if hits.first().is_some_and(|hit| hit.layout) {
            ui.label(format!("Keyboard layout · {corrected}"));
        }
        if prefix != Some('>') {
            hits.truncate(60);
        }
        let results = hits.iter().map(|hit| &hit.item);

        if hits.is_empty() {
            self.selected_tool = None;
            self.selected_device = None;
            self.selected_navigation = None;
            ui.label(loc("No matching results"));
            return None;
        }
        if let Some(selected) = &self.selected_tool
            && let Some(index) = results
                .clone()
                .position(|item| matches!(item, ResultItem::Tool(tool) if *tool == selected))
        {
            self.index = index;
        }
        let mut device_disappeared = false;
        if let Some(selected) = &self.selected_device {
            if let Some(index) = results.clone().position(
                |item| matches!(item, ResultItem::Device(entry) if entry.id() == *selected),
            ) {
                self.index = index;
            } else {
                device_disappeared = true;
            }
        }
        if let Some(selected) = self.selected_navigation.as_ref() {
            if let Some(index) = results
                .clone()
                .position(|item| item.usage_key(self.generation).as_ref() == Some(selected))
            {
                self.index = index;
            } else {
                device_disappeared = true;
            }
        }
        self.index = self
            .index
            .saturating_add_signed(movement)
            .min(hits.len() - 1);
        let selected = &hits[self.index].item;
        let selected_tool = match *selected {
            ResultItem::Tool(tool) => Some(tool),
            _ => None,
        };
        let changed = self.selected_tool.as_ref() != selected_tool;
        self.selected_tool = selected_tool.cloned();
        self.selected_device = match *selected {
            ResultItem::Device(entry) => Some(entry.id()),
            _ => None,
        };
        self.selected_navigation = match selected {
            item @ (ResultItem::Track { .. } | ResultItem::Node { .. }) => {
                item.usage_key(self.generation)
            }
            _ => None,
        };
        let mut picked = if self.selected_device.is_some() || self.selected_navigation.is_some() {
            (apply_mode.is_some() && (!device_disappeared || movement != 0)).then_some(self.index)
        } else {
            (enter
                && (!device_disappeared || movement != 0)
                && (!changed || query_changed || movement != 0)
                && (enter_press || !matches!(selected, ResultItem::Command { .. })))
            .then_some(self.index)
        };
        if let ResultItem::Command {
            disabled_reason: Some(reason),
            ..
        } = selected
        {
            ui.label(theme::secondary(*reason).color(theme::role_color(
                "DangerBright",
                theme::color(theme::DANGER),
            )));
        }
        if let (ResultItem::Device(entry), Some(workspace)) = (selected, workspace) {
            let target = self
                .device_target
                .destination(entry, mode, workspace)
                .map(|destination| destination.label(entry, workspace))
                .unwrap_or_else(str::to_owned);
            ui.label(
                theme::digits(target, 11.0)
                    .color(theme::role_color("TextStrong", theme::color(theme::INK))),
            );
            let new_track = ui
                .ctx()
                .format_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter));
            ui.label(theme::secondary(
                if entry.stage == ndms_session::DeviceKind::Instrument {
                    format!("{new_track} New track · Shift+Enter Keep open")
                } else {
                    "Alt+Enter Replace · Shift+Enter Keep open".into()
                },
            ));
        }
        if let ResultItem::Node { .. } = selected
            && let Some(target) = modular
        {
            let text = match target {
                Ok(track) => {
                    let name = workspace
                        .and_then(|ws| ws.song.track(track))
                        .map_or("Track", |row| &row.title);
                    format!("→ {name} · canvas, unconnected")
                }
                Err(reason) => reason.into(),
            };
            ui.label(text);
        }
        theme::palette::results(ui, self.settings_only).show(ui, |ui| {
            for (index, row) in hits.iter().enumerate() {
                if let Some((_, heading)) = headings.iter().find(|(row, _)| *row == index) {
                    theme::palette::heading(ui, heading);
                }
                let search::Hit {
                    found: hit,
                    layout,
                    item,
                    ..
                } = row;
                let (name, description, category) = item.text();
                let query = if *layout {
                    alternate_meaning.as_ref().unwrap()
                } else {
                    &meaning
                };
                let reason = query.reason(*hit);
                let mut label = format!("{name}   ·   {category}");
                if !reason.is_empty() {
                    label.push_str("   ·   ");
                    label.push_str(&reason);
                }
                let destination = match (item, workspace) {
                    (ResultItem::Device(entry), Some(workspace)) => {
                        Some(self.device_target.destination(entry, mode, workspace))
                    }
                    _ => None,
                };
                let enabled = item.enabled() && !matches!(destination, Some(Err(_)));
                let mut label = egui::RichText::new(label).font(theme::readable(12.0));
                if !enabled {
                    label = label.color(theme::role("TextMuted")); // CommandPaletteView.cs:379
                }
                let mut button = egui::Button::selectable(index == self.index, label)
                    .min_size(egui::vec2(ui.available_width(), 32.0))
                    .stroke(egui::Stroke::NONE)
                    .truncate();
                if let ResultItem::Command { shortcut, .. } = item
                    && !shortcut.is_empty()
                {
                    button = button.shortcut_text(
                        theme::digits(shortcut, 10.0).color(theme::color(theme::MUTED)),
                    );
                }
                let mut row = ui.add_enabled(enabled, button);
                if index == self.index {
                    theme::palette::selection_edge(ui, row.rect);
                }
                if let Some(Err(reason)) = destination {
                    row = row.on_disabled_hover_text(reason);
                }
                if let ResultItem::Command {
                    disabled_reason: Some(reason),
                    ..
                } = item
                {
                    row = row.on_disabled_hover_text(*reason);
                }
                if !reason.is_empty() {
                    row = row.on_hover_text(reason);
                }
                if matches!(item, ResultItem::Transform { .. }) {
                    row = row
                        .on_hover_text(description)
                        .on_disabled_hover_text(loc("Select a MIDI clip"));
                }
                if (query_changed || movement != 0) && index == self.index {
                    row.scroll_to_me(None);
                }
                if row.clicked() {
                    picked = Some(index);
                }
            }
        });
        let item = &hits.get(picked?)?.item;
        if ime || !item.enabled() || !ui.input(input_focused) || egui::Popup::is_any_open(ui.ctx())
        {
            return None;
        }
        match item {
            ResultItem::Command {
                command: PaletteCommand::Standard(command),
                ..
            } => Some(Action::RunPaletteCommand(
                *command,
                project.session.stamp(),
                ui.ctx().viewport_id(),
            )),
            ResultItem::Command {
                command: PaletteCommand::Envelope(command),
                ..
            } => {
                usage.record(UsageKey::Command(PaletteCommand::Envelope(*command)), true);
                Some(Action::AudioEnvelopeCommand(
                    self.envelope_target?,
                    *command,
                ))
            }
            ResultItem::Track { id, .. } => Some(Action::NavigatePaletteTrack(
                self.generation,
                *id,
                mode.new_track,
            )),
            ResultItem::Node { kind, .. } => Some(Action::AddPaletteModulator(
                workspace?.session.stamp(),
                modular?.ok()?,
                *kind,
                mode.keep_open,
            )),
            ResultItem::Device(entry) => {
                let workspace = workspace?;
                let destination = self
                    .device_target
                    .destination(entry, mode, workspace)
                    .ok()?;
                let insert =
                    Insert::new(workspace.session.stamp(), self.device_target, entry, mode);
                if let Some(question) = destination.confirmation(entry, workspace) {
                    self.replacement = Some((question, insert));
                    ui.ctx().request_repaint();
                    None
                } else {
                    Some(Action::InsertPaletteItem(insert))
                }
            }
            ResultItem::Transform {
                name,
                target: Some((stamp, clip)),
                ..
            } => Some(Action::OpenPaletteTransform(*stamp, *clip, name)),
            ResultItem::Tool(tool) if tool.declaration.params.is_empty() => {
                Some(Action::RunPaletteTool((*tool).clone().run(Map::new())))
            }
            ResultItem::Tool(tool) => {
                self.form = Some(Form::new((*tool).clone()));
                ui.ctx().request_repaint();
                None
            }
            ResultItem::Transform { target: None, .. } => None,
        }
    }
}

/// "keepDownbeats" or "keep_downbeats" as "Keep downbeats" (UserToolForm.cs 190-201).
fn parameter_label(name: &str) -> String {
    let mut label = String::new();
    let mut previous = None;
    for letter in name.chars() {
        let starts_word = letter.is_uppercase() && !previous.is_some_and(char::is_uppercase);
        previous = Some(letter);
        if (letter == '_' || starts_word) && !label.is_empty() && !label.ends_with(' ') {
            label.push(' ');
        }
        if letter == '_' {
            continue;
        }
        if label.is_empty() {
            label.extend(letter.to_uppercase());
        } else {
            label.extend(letter.to_lowercase());
        }
    }
    label.truncate(label.trim_end().len());
    label
}

struct Form {
    tool: PaletteTool,
    fields: Vec<Field>,
    focus_first: bool,
}

enum FormOutcome {
    Wait,
    Cancel,
    Run(Box<crate::scripting::ScriptAction>),
}

impl Form {
    fn new(tool: PaletteTool) -> Self {
        let fields = tool
            .declaration
            .ordered_params()
            .map(|(_, param)| Field::new(param))
            .collect();
        Self {
            tool,
            fields,
            focus_first: true,
        }
    }

    fn arguments(&self) -> Result<Map<String, Value>, String> {
        let values = self
            .tool
            .declaration
            .ordered_params()
            .zip(&self.fields)
            .try_fold(
                Map::new(),
                |mut values, ((name, parameter), field)| -> Result<_, String> {
                    if let Some(value) = field
                        .value(parameter)
                        .map_err(|error| format!("{}: {error}", parameter_label(name)))?
                    {
                        values.insert(name.clone(), value);
                    }
                    Ok(values)
                },
            )?;
        self.tool.declaration.validate_arguments(&values)?;
        Ok(values)
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        current: Option<&PaletteTool>,
        workspace: &Workspace,
    ) -> FormOutcome {
        ui.label(&self.tool.title);
        ui.label(match self.tool.declaration.can {
            ToolAccess::Read => "Reads the project",
            ToolAccess::Change => "Changes the project",
            ToolAccess::Destroy => {
                "Can delete project content. Destructive edits require confirmation."
            }
        });
        let current = current == Some(&self.tool);
        let enter = !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
        egui::ScrollArea::vertical()
            .max_height(270.0)
            .show(ui, |ui| {
                ui.add_enabled_ui(current, |ui| {
                    for (index, ((name, parameter), field)) in self
                        .tool
                        .declaration
                        .ordered_params()
                        .zip(&mut self.fields)
                        .enumerate()
                    {
                        ui.push_id(name, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let label = ui.label(parameter_label(name));
                                let field =
                                    field.show(ui, parameter, workspace).labelled_by(label.id);
                                if index == 0 && self.focus_first {
                                    field.request_focus();
                                }
                                if let Some(unit) = &parameter.unit {
                                    ui.label(unit);
                                }
                            });
                        });
                    }
                });
            });
        self.focus_first = false;
        let arguments = if current {
            self.arguments()
        } else {
            Err("The reviewed tool changed or its approval ended.".into())
        };
        if let Err(error) = &arguments {
            ui.colored_label(theme::role("Danger"), error);
        }
        ui.horizontal(|ui| {
            if ui.button(loc("Cancel")).clicked() {
                return FormOutcome::Cancel;
            }
            let run = ui
                .add_enabled(arguments.is_ok(), theme::primary_button("Run"))
                .clicked();
            if (run || enter)
                && let Ok(arguments) = arguments
            {
                return FormOutcome::Run(Box::new(self.tool.clone().run(arguments)));
            }
            FormOutcome::Wait
        })
        .inner
    }
}

enum Field {
    Text(String),
    Number(String),
    Range { value: f64, min: f64, max: f64 },
    Toggle(bool),
    Choice(String),
    Track(Option<u32>),
}

impl Field {
    fn new(parameter: &ToolParameter) -> Self {
        let default = parameter.default.as_ref();
        match parameter.kind {
            ParameterKind::Text => Self::Text(
                default
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            ),
            ParameterKind::Bool => {
                Self::Toggle(default.and_then(Value::as_bool).unwrap_or_default())
            }
            ParameterKind::Choice => Self::Choice(
                default
                    .and_then(Value::as_str)
                    .or_else(|| parameter.options.as_ref()?.first().map(String::as_str))
                    .unwrap_or_default()
                    .to_owned(),
            ),
            ParameterKind::Track => Self::Track(
                default
                    .and_then(Value::as_f64)
                    .filter(|id| (1.0..=f64::from(u32::MAX)).contains(id))
                    .map(|id| id as u32),
            ),
            kind => {
                if matches!(kind, ParameterKind::Number | ParameterKind::Int)
                    && let Some((mut min, mut max)) = parameter.min.zip(parameter.max)
                {
                    if kind == ParameterKind::Int {
                        min = min.ceil().max(-9_007_199_254_740_991.0);
                        max = max.floor().min(9_007_199_254_740_991.0);
                    }
                    if min.is_finite() && max.is_finite() && (max - min).is_finite() && min < max {
                        return Self::Range {
                            value: default.and_then(Value::as_f64).unwrap_or(min),
                            min,
                            max,
                        };
                    }
                }
                Self::Number(default.map(Value::to_string).unwrap_or_default())
            }
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        parameter: &ToolParameter,
        workspace: &Workspace,
    ) -> egui::Response {
        let response = match self {
            Self::Text(text) => theme::text_edit(
                ui,
                egui::TextEdit::singleline(text)
                    .char_limit(1024)
                    .desired_width(200.0),
            ),
            Self::Number(number) => theme::text_edit(
                ui,
                egui::TextEdit::singleline(number)
                    .char_limit(32)
                    .desired_width(80.0)
                    .hint_text(loc("Default")),
            ),
            Self::Range { value, min, max } => {
                let slider = egui::Slider::new(value, *min..=*max);
                ui.add(if parameter.kind == ParameterKind::Int {
                    slider.integer()
                } else {
                    slider
                })
            }
            Self::Toggle(value) => ui.checkbox(value, loc("Yes")),
            Self::Choice(value) => {
                egui::ComboBox::from_id_salt("choice")
                    .selected_text(value.as_str())
                    .show_ui(ui, |ui| {
                        for option in parameter.options.iter().flatten() {
                            ui.selectable_value(value, option.clone(), option);
                        }
                    })
                    .response
            }
            Self::Track(value) => {
                let tracks = workspace.song.tracks.iter().filter_map(|track| {
                    u32::try_from(u64::from(track.id))
                        .ok()
                        .map(|id| (id, track.title.as_str()))
                });
                if value.is_some_and(|id| !tracks.clone().any(|(track, _)| track == id)) {
                    *value = None;
                }
                let label = tracks
                    .clone()
                    .find_map(|(id, name)| (*value == Some(id)).then_some(name))
                    .unwrap_or("Selected track");
                egui::ComboBox::from_id_salt("track")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(value, None, loc("Selected track"));
                        for (id, name) in tracks {
                            ui.selectable_value(value, Some(id), name);
                        }
                    })
                    .response
            }
        };
        response.on_hover_text(parameter.description.as_deref().unwrap_or_default())
    }

    fn value(&self, parameter: &ToolParameter) -> Result<Option<Value>, &'static str> {
        let kind = parameter.kind;
        let value = match self {
            Self::Text(text) | Self::Choice(text) => Value::from(text.as_str()),
            Self::Toggle(value) => Value::from(*value),
            Self::Track(track) => return Ok(track.map(Value::from)),
            Self::Range { value, .. } if kind == ParameterKind::Int => Value::from(*value as i64),
            Self::Range { value, .. } => Value::from(*value),
            Self::Number(text) => {
                let text = text.trim();
                if text.is_empty() {
                    return Ok(None);
                }
                let value = text.parse::<f64>().map_err(|_| "enter a number")?;
                if !value.is_finite() {
                    return Err("enter a finite number");
                }
                // Nota.App/Scripting/UserToolForm.cs 153-156 moves the value into the range.
                let value = value.max(parameter.min.unwrap_or(f64::NEG_INFINITY));
                let value = value.min(parameter.max.unwrap_or(f64::INFINITY));
                if kind == ParameterKind::Number {
                    Value::from(value)
                } else {
                    let value = value.round_ties_even();
                    if value.abs() > 9_007_199_254_740_991.0 {
                        return Err("enter an integer");
                    }
                    Value::from(value as i64)
                }
            }
        };
        Ok(Some(value))
    }
}

#[cfg(test)]
mod tests;
