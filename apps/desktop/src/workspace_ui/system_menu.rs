// SPDX-License-Identifier: AGPL-3.0-only

//! The menus of the macOS system menu bar, as rows without AppKit. Their order follows
//! MainWindow.axaml:19 to 131; what Nota has no menu for comes after it.

use super::*;
use egui::{KeyboardShortcut, Modifiers};
use std::path::PathBuf;

#[cfg(test)]
mod tests;

/// What a row does when it is chosen.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Entry {
    Command(Shortcut),
    Palette,
    OpenRecent(PathBuf),
    ImportInstrument,
    Recovery,
    RenameTrack,
    Analysis,
    ForgetCustomApprovals,
    Mcp,
    StopMcp,
    Remote,
    Assistant,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    pub(crate) entry: Entry,
    pub(crate) title: String,
    pub(crate) key: Option<KeyboardShortcut>,
    pub(crate) enabled: bool,
    pub(crate) checked: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Row {
    Line,
    Item(Item),
    Menu(String, Vec<Row>),
}

/// The commands that Nota runs without a project.
fn needs_no_project(id: Shortcut) -> bool {
    use Shortcut::*;
    matches!(
        id,
        New | Open
            | Quit
            | SettingsOpen
            | Downloads
            | Documentation
            | WhatsNew
            | CheckUpdates
            | About
            | Fullscreen
            | ToggleAssistant
            | HeadersRight
    )
}

impl Desktop {
    /// Whether the system menu bar can act on the main window. A dialog keeps its menus grey, as
    /// it keeps the menus inside the window from being clicked.
    fn system_menu_available(&self, ctx: &Context) -> bool {
        self.startup.is_none()
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && !self.strata_busy()
            && !self.settings.is_open()
            && self.palette.is_none()
            && !self.exit_approved
            && ctx.memory(|memory| memory.top_modal_layer().is_none())
    }

    fn system_action(&self, id: Shortcut, ctx: &Context) -> Option<Action> {
        use Shortcut::*;
        if self.workspace.is_some() && !self.show_welcome {
            return self.command_action(id, ctx, ViewportId::ROOT).ok();
        }
        if !needs_no_project(id) {
            return None;
        }
        Some(match id {
            New => Action::Transition(Transition::New),
            Open => Action::OpenPicker,
            Quit => Action::Transition(Transition::Quit),
            CheckUpdates => Action::OpenUpdates { check: true },
            Fullscreen => Action::ToggleFullscreen,
            ToggleAssistant => Action::ToggleAssistant,
            _ => Action::WindowCommand(id),
        })
    }

    fn system_checked(&self, id: Shortcut, ctx: &Context) -> bool {
        use Shortcut::*;
        let prefs = &self.settings.current;
        let mixer = self.show_mixer && (self.detached || !self.clip_maximized);
        let transport = |name: &str| {
            self.workspace
                .as_ref()
                .is_some_and(|ws| ws.session.document().manifest()["transport"][name] == true)
        };
        match id {
            ShowArrangement => self.view == View::Arrangement,
            ShowSession => self.view == View::Session,
            ShowModular => self.view == View::Modular,
            ShowMixer => mixer,
            FloatMixer => self.detached,
            MidiRoutes => {
                mixer
                    && ctx.data_mut(|data| {
                        data.get_persisted::<bool>(crate::mixer::routes_id())
                            .unwrap_or_default()
                    })
            }
            ToggleBrowser => self.browser_visible && !self.clip_maximized,
            ToggleDetail => self.detail_docked(),
            MaximizeClip => self.clip_maximized,
            ToggleOverview => prefs.arrangement_show_overview,
            ToggleSections => prefs.arrangement_show_sections,
            ToggleMeterTrack => prefs.arrangement_show_meter_track,
            ToggleAssistant => self.assistant_visible(),
            ShowScripts => self.scripts_visible,
            HeadersRight => {
                prefs.dock_placement.track_headers == super::dock::TrackHeadersSide::Right
            }
            Follow => self
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.arrangement.follow),
            LockEnvelopes => self
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.session.automation_locked()),
            Play => self.playback.playing,
            Record => self.recording.capturing(),
            ArmOnSelect => prefs.arm_on_select,
            Loop => transport("loopOn"),
            Metronome => transport("metronomeOn"),
            GridNarrower | GridWider | GridTriplets | GridSnap | GridAdaptive => self
                .grid_target(ctx, ViewportId::ROOT)
                .and_then(|(target, _)| {
                    let grid = match target {
                        GridTarget::Arrangement => prefs.arrangement_grid,
                        GridTarget::Clip => prefs.clip_grid,
                    };
                    grid.checked(id)
                })
                .unwrap_or_default(),
            _ => false,
        }
    }

    fn first_key(&self, id: Shortcut) -> Option<KeyboardShortcut> {
        self.settings
            .current
            .bindings(id)
            .into_iter()
            .flatten()
            .next()
    }

    pub(crate) fn system_command(&self, id: Shortcut, ctx: &Context) -> Item {
        let (_, name, ..) = id.info().expect("menu command");
        let prefs = &self.settings.current;
        let title = match id {
            Shortcut::ClipNames => prefs.arrangement_clip_names.label(),
            Shortcut::ToggleSections => "Sections",
            _ => name,
        };
        Item {
            entry: Entry::Command(id),
            title: self.settings.preview().translation().text(title).to_owned(),
            key: self.first_key(id),
            enabled: self.system_menu_available(ctx) && self.system_action(id, ctx).is_some(),
            checked: self.system_checked(id, ctx),
        }
    }

    pub(crate) fn system_menus(&self, ctx: &Context) -> Vec<(String, Vec<Row>)> {
        use Shortcut::*;
        let translation = self.settings.preview().translation();
        let tr = |text: &'static str| translation.text(text).to_owned();
        let available = self.system_menu_available(ctx);
        let project = self.workspace.is_some() && !self.show_welcome;
        let command = |id| Row::Item(self.system_command(id, ctx));
        let other = |entry, title, enabled: bool| {
            Row::Item(Item {
                entry,
                title: tr(title),
                key: None,
                enabled: available && enabled,
                checked: false,
            })
        };
        let recent: Vec<_> = self
            .recent
            .available()
            .map(|project| {
                Row::Item(Item {
                    entry: Entry::OpenRecent(project.path.clone()),
                    title: project.title.clone(),
                    key: None,
                    enabled: available,
                    checked: false,
                })
            })
            .collect();
        let mut file = vec![
            command(New),
            command(Open),
            Row::Menu(tr("Open recent"), recent),
            command(Save),
            command(SaveAs),
            command(SaveVersionWithNote),
            command(SaveVersion),
            command(History),
            Row::Line,
            command(ImportAudio),
            other(
                Entry::ImportInstrument,
                "Import SF2 or SFZ instrument…",
                project && !self.recording.busy(),
            ),
            command(Export),
            Row::Line,
            other(
                Entry::Recovery,
                "Crash recovery…",
                self.recovery_offer.is_some(),
            ),
        ];
        if self.recent.available().next().is_none() {
            file.remove(2);
        }
        let keyed = |id, row| match row {
            Row::Item(item) => Row::Item(Item {
                key: self.first_key(id),
                ..item
            }),
            row => row,
        };
        let selected = self
            .workspace
            .as_ref()
            .is_some_and(|ws| ws.arrangement.selection.is_some());
        let edit = vec![
            command(Undo),
            command(Redo),
            Row::Line,
            command(EditDuplicate),
            command(InsertScene),
            command(EditSplit),
            command(Consolidate),
            command(EditDuplicateTime),
            command(EditInsertSilence),
            Row::Line,
            command(LockEnvelopes),
            Row::Line,
            command(EditCut),
            command(EditCopy),
            command(EditPaste),
            command(PasteBounced),
            command(EditPasteLinked),
            command(EditCopyAcross),
            command(EditDelete),
            command(EditSelectAll),
            command(EditToggleActive),
            Row::Line,
            Row::Menu(tr("Grid"), crate::edit_grid::GRID_KEYS.map(command).into()),
            keyed(
                Rename,
                other(Entry::RenameTrack, "Rename track…", project && selected),
            ),
        ];
        let view = vec![
            keyed(
                CommandPalette,
                other(Entry::Palette, "Command palette…", self.palette_available()),
            ),
            Row::Line,
            command(ShowMixer),
            command(ShowScripts),
            command(ToggleAssistant),
            command(FloatMixer),
            command(MidiRoutes),
            command(ConnectPhone),
            command(ArticulationMaps),
            Row::Line,
            command(ToggleBrowser),
            command(ToggleDetail),
            command(MaximizeClip),
            command(ToggleOverview),
            command(ToggleSections),
            command(ToggleMeterTrack),
            command(Fullscreen),
            Row::Line,
            command(Follow),
            command(ShowPlayhead),
            Row::Line,
            command(ClipNames),
            command(HeadersRight),
            Row::Line,
            command(ShowArrangement),
            command(ShowSession),
            command(ShowModular),
            command(ShowDevices),
            command(PopOutDetail),
        ];
        let transport = [
            Play,
            PlayPause,
            Stop,
            Record,
            RetryTake,
            ArmOnSelect,
            Loop,
            LoopRecordMode,
            Metronome,
        ];
        let running = self.mcp.server.is_some();
        let mut tools = vec![
            other(Entry::Analysis, "Audio analysis…", true),
            command(Downloads),
            other(
                Entry::ForgetCustomApprovals,
                "Forget all remembered Custom DSP approvals",
                self.playback.has_remembered_custom_approvals(),
            ),
            Row::Line,
            other(
                Entry::Mcp,
                if running {
                    "Local MCP · Running"
                } else {
                    "Local MCP…"
                },
                true,
            ),
            other(
                Entry::Remote,
                if self.remote.running() {
                    "Remote Control · Running"
                } else {
                    "Remote Control…"
                },
                true,
            ),
            other(Entry::Assistant, "Assistant…", true),
        ];
        if running {
            tools.insert(5, other(Entry::StopMcp, "Stop local MCP", true));
        }
        vec![
            (tr("File"), file),
            (tr("Edit"), edit),
            (tr("View"), view),
            (tr("Transport"), transport.map(command).into()),
            (tr("Tools"), tools),
            (
                tr("Help"),
                [Documentation, WhatsNew, CheckUpdates].map(command).into(),
            ),
        ]
    }

    /// Runs a chosen row. The bar can be older than the project, so this asks again whether the
    /// row still applies.
    pub(crate) fn run_system_entry(&mut self, entry: Entry, ctx: &Context) {
        if !self.system_menu_available(ctx) {
            return;
        }
        let project = self.workspace.is_some() && !self.show_welcome;
        let action = match entry {
            Entry::Command(id) => self.system_action(id, ctx),
            Entry::Palette => self.palette_available().then_some(Action::TogglePalette),
            Entry::OpenRecent(path) => Some(Action::Transition(Transition::Open(path))),
            Entry::ImportInstrument => {
                (project && !self.recording.busy()).then_some(Action::ImportMosaic)
            }
            Entry::Recovery => self.recovery_offer.is_some().then_some(Action::Recovery),
            Entry::RenameTrack => project.then_some(Action::Rename),
            Entry::Analysis => {
                self.analysis_visible = true;
                None
            }
            Entry::ForgetCustomApprovals => self
                .playback
                .has_remembered_custom_approvals()
                .then_some(Action::ForgetCustomApprovals),
            Entry::Mcp => Some(Action::OpenMcp),
            Entry::StopMcp => self.mcp.server.is_some().then_some(Action::StopMcp),
            Entry::Remote => Some(Action::OpenRemote),
            Entry::Assistant => Some(Action::OpenAssistant),
        };
        if let Some(action) = action {
            self.dispatch(action, ctx);
        }
        ctx.request_repaint();
    }
}

/// Whether two lists differ in nothing but what their items show.
pub(crate) fn same_rows(a: &[Row], b: &[Row]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|rows| match rows {
            (Row::Line, Row::Line) => true,
            (Row::Item(a), Row::Item(b)) => a.entry == b.entry,
            (Row::Menu(a, inner), Row::Menu(b, rows)) => a == b && same_rows(inner, rows),
            _ => false,
        })
}

/// How AppKit writes a key in a menu: its character, and the modifiers it draws.
pub(crate) fn key_equivalent(shortcut: KeyboardShortcut) -> Option<(String, Modifiers)> {
    let key = shortcut.logical_key;
    let named = match key {
        Key::Enter => '\r',
        Key::Tab => '\t',
        Key::Space => ' ',
        Key::Escape => '\u{1b}',
        Key::Backspace => '\u{8}',
        Key::ArrowUp => '\u{f700}',
        Key::ArrowDown => '\u{f701}',
        Key::ArrowLeft => '\u{f702}',
        Key::ArrowRight => '\u{f703}',
        Key::Insert => '\u{f727}',
        Key::Delete => '\u{f728}',
        Key::Home => '\u{f729}',
        Key::End => '\u{f72b}',
        Key::PageUp => '\u{f72c}',
        Key::PageDown => '\u{f72d}',
        _ => {
            let name = key.symbol_or_name();
            let function = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok());
            let mut letters = name.chars();
            match (function, letters.next(), letters.next()) {
                (Some(number), ..) => char::from_u32(0xf703 + number)?,
                (None, Some(letter), None) => letter.to_ascii_lowercase(),
                _ => return None,
            }
        }
    };
    Some((named.to_string(), shortcut.modifiers))
}
