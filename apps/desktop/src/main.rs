// SPDX-License-Identifier: AGPL-3.0-only

mod arrangement;
mod files;
#[cfg(target_os = "macos")]
mod mac_quit;
#[cfg(target_os = "macos")]
mod midi_monitor;
mod mixer;
mod playback;
mod song;
mod theme;
mod workspace_ui;

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Context, Event, ImeEvent, Key, Modifiers, ViewportCommand};
use ndms_history::{HistoryIndex, RecoveryInfo, RecoverySession, RecoveryStore};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackId, TrackKind};

use arrangement::Arrangement;
use playback::{Devices, Playback};
use song::{Assets, Song};

const APP_ID: &str = "ndms.desktop";
const RECOVERY_INTERVAL: Duration = Duration::from_secs(30);

fn main() -> eframe::Result {
    let path = match files::initial_path() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let state_root = std::env::var_os("NDMS_DESKTOP_STATE_DIR").map(PathBuf::from);
    let options = eframe::NativeOptions {
        persistence_path: state_root.as_ref().map(|path| path.join("desktop.ron")),
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_inner_size([1352.0, 872.0])
            .with_min_inner_size([940.0, 620.0]),
        ..Default::default()
    };
    eframe::run_native(
        "NDMS",
        options,
        Box::new(move |creation| Ok(Box::new(Desktop::new(creation, path, state_root)?))),
    )
}

struct Workspace {
    session: ProjectSession,
    song: Song,
    assets: Assets,
    arrangement: Arrangement,
}

impl Workspace {
    fn new(document: ProjectDocument, ctx: &Context) -> Self {
        let assets = Assets::load(&document, ctx);
        let session = ProjectSession::new(document);
        let song = Song::read(&session, &assets);
        let mut arrangement = Arrangement::default();
        if let Some(track) = song.tracks.first() {
            arrangement.select(track.id);
        }
        Self {
            session,
            song,
            assets,
            arrangement,
        }
    }

    fn refresh(&mut self) {
        self.song = Song::read(&self.session, &self.assets);
        if self
            .arrangement
            .selection
            .is_some_and(|selection| self.song.track(selection.track).is_none())
        {
            self.arrangement.selection =
                self.song
                    .tracks
                    .first()
                    .map(|track| arrangement::Selection {
                        track: track.id,
                        clip: None,
                    });
        }
    }

    fn path(&self) -> Option<&Path> {
        let path = self.session.document().root();
        (!path.as_os_str().is_empty()).then_some(path)
    }

    fn title(&self) -> String {
        self.path().map_or_else(|| "Untitled".into(), files::title)
    }

    fn asset_issues(&self) -> usize {
        self.assets
            .waveforms
            .values()
            .filter(|result| result.is_err())
            .count()
    }

    fn issue_count(&self) -> usize {
        self.song.warnings.len()
            + self.asset_issues()
            + usize::from(matches!(self.assets.validation, Some(Err(_))))
    }

    fn playable(&self) -> bool {
        matches!(self.assets.validation, Some(Ok(()))) && self.song.end_beat > 0.0
    }
}

enum Transition {
    New,
    Open(PathBuf),
    Checkout { id: String, destination: PathBuf },
    Restore(PathBuf),
    Quit,
}

enum Modal {
    Changes(Transition),
    Recovery,
    Rename {
        track: TrackId,
        value: String,
        initial_focus: bool,
    },
    Versions(HistoryIndex),
}

enum Action {
    Transition(Transition),
    OpenPicker,
    SaveAs { version: bool },
    Export,
    PlayStop,
    Stop,
    Seek(f64),
    Undo,
    Redo,
    AddTrack,
    Commands(Vec<Command>),
    SelectTrack(TrackId),
    Rename,
    DeviceWindow,
    Recovery,
    History,
    Connect(ndms_io::OutputSettings),
}

#[derive(Default, PartialEq, Eq)]
enum Inspector {
    #[default]
    Selection,
    Project,
    Issues,
}

struct Notice {
    message: String,
    error: bool,
}

struct Desktop {
    workspace: Option<Workspace>,
    playback: Playback,
    devices: Devices,
    recovery: Option<RecoverySession>,
    recovery_offer: Option<RecoveryInfo>,
    autosave_at: Option<Instant>,
    recent: Vec<PathBuf>,
    modal: Option<Modal>,
    inspector: Inspector,
    notice: Option<Notice>,
    export: Option<mpsc::Receiver<files::ExportResult>>,
    detached: bool,
    show_mixer: bool,
    show_inspector: bool,
    exit_approved: bool,
    #[cfg(target_os = "macos")]
    mac_quit: Option<mac_quit::QuitMenu>,
    ime_active: bool,
    ime_input: bool,
    title: String,
}

impl Desktop {
    fn new(
        creation: &eframe::CreationContext<'_>,
        path: Option<PathBuf>,
        state_root: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        let recent = creation
            .storage
            .and_then(|storage| eframe::get_value(storage, "recent"))
            .unwrap_or_default();
        #[cfg(target_os = "macos")]
        let quit = mac_quit::QuitMenu::install(&creation.egui_ctx)?;
        let app = Self::initialize(
            &creation.egui_ctx,
            recent,
            path,
            state_root.or_else(|| eframe::storage_dir(APP_ID)),
        );
        #[cfg(target_os = "macos")]
        let app = Self {
            mac_quit: Some(quit),
            ..app
        };
        Ok(app)
    }

    fn initialize(
        ctx: &Context,
        recent: Vec<PathBuf>,
        path: Option<PathBuf>,
        state_root: Option<PathBuf>,
    ) -> Self {
        theme::install(ctx);
        let mut app = Self {
            workspace: None,
            playback: Playback::default(),
            devices: Devices::default(),
            recovery: None,
            recovery_offer: None,
            autosave_at: None,
            recent,
            modal: None,
            inspector: Inspector::default(),
            notice: None,
            export: None,
            detached: false,
            show_mixer: true,
            show_inspector: true,
            exit_approved: false,
            #[cfg(target_os = "macos")]
            mac_quit: None,
            ime_active: false,
            ime_input: false,
            title: "NDMS".into(),
        };
        if let Some(path) = path {
            app.perform(Transition::Open(files::bundle_from_path(path)), ctx);
        }
        if let Some(root) = state_root {
            let store = RecoveryStore::new(&root.join("recovery"));
            let initialized = store
                .discover()
                .and_then(|offer| store.begin_session().map(|session| (offer, session)));
            match initialized {
                Ok((offer, session)) => {
                    app.modal = offer.as_ref().map(|_| Modal::Recovery);
                    app.recovery_offer = offer;
                    app.recovery = Some(session);
                }
                Err(error) => app.error("Crash recovery unavailable", error),
            }
        }
        app
    }

    fn dirty(&self) -> bool {
        self.workspace
            .as_ref()
            .is_some_and(|workspace| workspace.session.is_dirty())
    }

    fn path(&self) -> Option<&Path> {
        self.workspace.as_ref().and_then(Workspace::path)
    }

    fn parent(&self) -> Option<&Path> {
        self.path().and_then(Path::parent)
    }

    fn title(&self) -> String {
        self.workspace
            .as_ref()
            .map_or_else(|| "NDMS".into(), Workspace::title)
    }

    fn status(&mut self, message: impl Into<String>) {
        self.notice = Some(Notice {
            message: message.into(),
            error: false,
        });
    }

    fn error(&mut self, task: &str, error: impl std::fmt::Display) {
        self.notice = Some(Notice {
            message: format!("{task}. {error}"),
            error: true,
        });
    }

    fn remember(&mut self, path: PathBuf) {
        self.recent.retain(|entry| entry != &path);
        self.recent.insert(0, path);
        self.recent.truncate(8);
    }

    fn replace(&mut self, document: ProjectDocument, ctx: &Context) {
        if !document.root().as_os_str().is_empty() {
            self.remember(document.root().to_path_buf());
        }
        self.playback.replace_project();
        self.workspace = Some(Workspace::new(document, ctx));
        self.inspector = Inspector::Selection;
        self.autosave_at = None;
        self.clear_snapshot();
    }

    fn clear_snapshot(&mut self) {
        if self.recovery_offer.is_some() {
            return;
        }
        if let Some(recovery) = &mut self.recovery
            && let Err(error) = recovery.dismiss_recovery()
        {
            self.error("Could not clear the recovery snapshot", error);
        }
    }

    fn dismiss_offer(&mut self) -> bool {
        let Some(recovery) = &mut self.recovery else {
            return false;
        };
        match recovery.dismiss_recovery() {
            Ok(()) => {
                self.recovery_offer = None;
                true
            }
            Err(error) => {
                self.error("Could not dismiss the recovery snapshot", error);
                false
            }
        }
    }

    fn request_transition(&mut self, transition: Transition, ctx: &Context) {
        if matches!(transition, Transition::Quit) && self.export.is_some() {
            self.status("Wait for the WAV export to finish before closing.");
            return;
        }
        if self.dirty() {
            if matches!(transition, Transition::Quit) {
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Focus);
            }
            self.modal = Some(Modal::Changes(transition));
        } else {
            self.perform(transition, ctx);
        }
    }

    fn finish_save_transition(&mut self, transition: Transition, saved: bool, ctx: &Context) {
        if saved {
            self.perform(transition, ctx);
        } else {
            self.modal = Some(Modal::Changes(transition));
        }
    }

    fn perform(&mut self, transition: Transition, ctx: &Context) {
        match transition {
            Transition::New => {
                self.replace(ProjectDocument::new(), ctx);
                self.status("New project");
            }
            Transition::Open(path) => match ProjectDocument::open(&path) {
                Ok(document) => {
                    self.replace(document, ctx);
                    self.status(format!("Opened {}", files::title(&path)));
                }
                Err(error) => self.error("Could not open project", error),
            },
            Transition::Checkout { id, destination } => {
                let Some(bundle) = self.path() else { return };
                match ndms_history::checkout_version(bundle, &id, &destination) {
                    Ok(document) => {
                        self.replace(document, ctx);
                        self.status(format!("Opened version as {}", files::title(&destination)));
                    }
                    Err(error) => self.error("Could not open this version", error),
                }
            }
            Transition::Restore(destination) => {
                let Some(offer) = &self.recovery_offer else {
                    return;
                };
                match offer.restore(&destination) {
                    Ok(document) => {
                        self.replace(document, ctx);
                        self.status(format!("Recovered as {}", files::title(&destination)));
                        self.dismiss_offer();
                    }
                    Err(error) => {
                        self.error("Could not recover project", error);
                        self.modal = Some(Modal::Recovery);
                    }
                }
            }
            Transition::Quit => {
                self.exit_approved = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn save_as(&mut self, ctx: &Context, version: bool) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let suggestion = if workspace.path().is_some() {
            format!("{} copy", workspace.title())
        } else {
            workspace.title()
        };
        let dialog = if version {
            "Save version as a new project"
        } else {
            "Save project as"
        };
        let Some(destination) =
            files::choose_destination(dialog, &suggestion, "nota", self.parent())
        else {
            return false;
        };
        self.save_to(ctx, &destination, version)
    }

    fn save_to(&mut self, ctx: &Context, destination: &Path, version: bool) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let document = workspace.session.document();
        let saved = if version {
            ndms_history::save_version(document, destination, None)
                .map_err(|error| error.to_string())
        } else {
            ndms_storage::save_as(document, destination).map_err(|error| error.to_string())
        };
        let document = match saved {
            Ok(document) => document,
            Err(error) => {
                self.error("Could not save project", error);
                return false;
            }
        };
        let path = document.root().to_path_buf();
        let workspace = self.workspace.as_mut().expect("workspace already checked");
        match workspace.session.mark_saved_as(document) {
            Ok(()) => {
                self.playback.update_graph(ctx, &workspace.session);
                self.remember(path);
                self.clear_snapshot();
                self.status(format!("Saved {}", files::title(destination)));
                true
            }
            Err(error) => {
                self.error(
                    &format!(
                        "Copy saved at {}. Could not switch the editing session to it",
                        path.display()
                    ),
                    error,
                );
                false
            }
        }
    }

    fn edit(
        &mut self,
        ctx: &Context,
        edit: impl FnOnce(
            &mut ProjectSession,
        ) -> Result<ndms_session::Stamp, ndms_session::SessionError>,
    ) {
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let previous = workspace.session.stamp();
        match edit(&mut workspace.session) {
            Ok(stamp) if stamp != previous => {
                workspace.refresh();
                self.playback.update_graph(ctx, &workspace.session);
                if workspace.session.is_dirty() {
                    self.autosave_at
                        .get_or_insert_with(|| Instant::now() + RECOVERY_INTERVAL);
                    ctx.request_repaint_after(RECOVERY_INTERVAL);
                } else {
                    self.autosave_at = None;
                    self.clear_snapshot();
                }
                self.notice = None;
            }
            Ok(_) => {}
            Err(error) => self.error("Could not edit project", error),
        }
    }

    fn dispatch(&mut self, action: Action, ctx: &Context) {
        match action {
            Action::Transition(transition) => self.request_transition(transition, ctx),
            Action::OpenPicker => {
                if let Some(path) = files::pick_bundle(self.parent()) {
                    self.request_transition(Transition::Open(path), ctx);
                }
            }
            Action::SaveAs { version } => {
                self.save_as(ctx, version);
            }
            Action::Export => {
                if !self.export_ready() {
                    return;
                }
                let Some(workspace) = &self.workspace else {
                    return;
                };
                if let Some(path) = files::choose_destination(
                    "Export stereo WAV",
                    &workspace.title(),
                    "wav",
                    self.parent(),
                ) {
                    self.export =
                        Some(files::start_export(ctx, workspace.session.document(), path));
                    self.status("Exporting 48 kHz stereo WAV…");
                }
            }
            Action::PlayStop => {
                if self.playback.playing {
                    if let Some(workspace) = &self.workspace {
                        self.playback.pause(&workspace.song.tempo);
                    }
                } else if let Some(workspace) = &self.workspace
                    && workspace.playable()
                    && let Err(error) = self.playback.play(
                        &workspace.session,
                        &workspace.song.tempo,
                        workspace.song.end_beat,
                    )
                {
                    self.error("Could not start playback", error);
                }
            }
            Action::Stop => self.playback.stop(),
            Action::Seek(beat) => {
                if let Some(workspace) = &self.workspace {
                    self.playback.seek(beat, &workspace.song.tempo);
                }
            }
            Action::Undo => {
                if self
                    .workspace
                    .as_ref()
                    .is_some_and(|ws| ws.session.can_undo())
                {
                    self.edit(ctx, |session| session.undo(session.stamp()));
                }
            }
            Action::Redo => {
                if self
                    .workspace
                    .as_ref()
                    .is_some_and(|ws| ws.session.can_redo())
                {
                    self.edit(ctx, |session| session.redo(session.stamp()));
                }
            }
            Action::AddTrack => {
                let Some(workspace) = &self.workspace else {
                    return;
                };
                let position = workspace.song.tracks.len();
                let command = Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: format!("Audio {}", position + 1),
                };
                self.edit(ctx, |session| session.apply(session.stamp(), &[command]));
                if let Some(workspace) = &mut self.workspace
                    && let Some(track) = workspace.session.track_id(position)
                {
                    workspace.arrangement.select(track);
                }
            }
            Action::Commands(commands) => {
                if !commands.is_empty() {
                    self.edit(ctx, |session| session.apply(session.stamp(), &commands));
                }
            }
            Action::SelectTrack(track) => {
                if let Some(workspace) = &mut self.workspace {
                    workspace.arrangement.select(track);
                }
            }
            Action::Rename => {
                if let Some(workspace) = &self.workspace
                    && let Some(track) = workspace
                        .arrangement
                        .selection
                        .and_then(|selection| workspace.song.track(selection.track))
                {
                    self.modal = Some(Modal::Rename {
                        track: track.id,
                        value: track.title.clone(),
                        initial_focus: true,
                    });
                }
            }
            Action::DeviceWindow => self.devices.open(),
            Action::Recovery => {
                if self.recovery_offer.is_some() {
                    self.modal = Some(Modal::Recovery);
                }
            }
            Action::History => {
                let Some(path) = self.path() else { return };
                match ndms_history::read_history(path) {
                    Ok(index) => self.modal = Some(Modal::Versions(index)),
                    Err(error) => self.error("Could not read version history", error),
                }
            }
            Action::Connect(settings) => {
                if let Some(workspace) = &self.workspace {
                    match self.playback.connect(&workspace.session, settings) {
                        Ok(()) => self.status("Audio output connected"),
                        Err(error) => self.error("Could not connect audio output", error),
                    }
                }
            }
        }
    }

    fn tick(&mut self, ctx: &Context) {
        if let Some(workspace) = &mut self.workspace {
            if workspace.assets.poll() {
                workspace.refresh();
            }
            self.playback
                .tick(ctx, &workspace.song.tempo, workspace.song.end_beat);
        }
        if let Some(export) = &self.export {
            match export.try_recv() {
                Ok(Ok(path)) => {
                    self.export = None;
                    self.status(format!("Exported {}", path.display()));
                }
                Ok(Err(error)) => {
                    self.export = None;
                    self.error("Could not export WAV", error);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.export = None;
                    self.error("Could not export WAV", "The render worker stopped.");
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(workspace) = &self.workspace
            && workspace.session.is_dirty()
            && self.recovery_offer.is_none()
            && let Some(recovery) = &mut self.recovery
        {
            let now = Instant::now();
            let next = self.autosave_at.get_or_insert(now + RECOVERY_INTERVAL);
            if now >= *next {
                let result = recovery.autosave(workspace.session.document(), workspace.path());
                *next = now + RECOVERY_INTERVAL;
                if let Err(error) = result {
                    self.error("Could not update crash recovery", error);
                }
                ctx.request_repaint_after(RECOVERY_INTERVAL);
            } else {
                ctx.request_repaint_after(next.saturating_duration_since(now));
            }
        }
    }

    fn defer_quit(
        &self,
        ctx: &Context,
        close_requested: bool,
        menu_requested: bool,
        actions: &mut Vec<Action>,
    ) {
        if self.exit_approved {
            return;
        }
        if close_requested {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        if close_requested || menu_requested {
            if self.modal.is_none() {
                if let Some(id) = focused_text(ctx) {
                    ctx.memory_mut(|memory| memory.surrender_focus(id));
                }
                actions.push(Action::Transition(Transition::Quit));
            } else if menu_requested {
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, ViewportCommand::Focus);
            }
        }
    }

    fn shortcuts(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        if self.modal.is_some() || self.ime_active || self.ime_input {
            return;
        }
        let text_active = focused_text(ctx);
        let prior_actions = actions.len();
        ctx.input_mut(|input| {
            for (modifiers, key, action) in [
                (
                    Modifiers::COMMAND,
                    Key::N,
                    Action::Transition(Transition::New),
                ),
                (Modifiers::COMMAND, Key::O, Action::OpenPicker),
                (
                    Modifiers::COMMAND,
                    Key::S,
                    Action::SaveAs { version: false },
                ),
                (Modifiers::COMMAND, Key::E, Action::Export),
                (
                    Modifiers::COMMAND,
                    Key::Q,
                    Action::Transition(Transition::Quit),
                ),
            ] {
                if input.consume_key(modifiers, key) {
                    actions.push(action);
                }
            }
            if text_active.is_some() {
                return;
            }
            for (modifiers, key, action) in [
                (Modifiers::COMMAND | Modifiers::SHIFT, Key::Z, Action::Redo),
                (Modifiers::COMMAND, Key::Z, Action::Undo),
                (Modifiers::NONE, Key::F2, Action::Rename),
                (Modifiers::NONE, Key::Home, Action::Seek(0.0)),
            ] {
                if input.consume_key(modifiers, key) {
                    actions.push(action);
                }
            }
            if self.workspace.is_some() && input.consume_key(Modifiers::NONE, Key::Space) {
                actions.push(Action::PlayStop);
            }
            if let Some(workspace) = &mut self.workspace {
                if input.consume_key(Modifiers::NONE, Key::Minus) {
                    workspace.arrangement.zoom_at(0.8, 0.0);
                }
                if input.consume_key(Modifiers::NONE, Key::Equals) {
                    workspace.arrangement.zoom_at(1.25, 0.0);
                }
            }
        });
        if actions.len() > prior_actions
            && let Some(id) = text_active
        {
            ctx.memory_mut(|memory| memory.surrender_focus(id));
        }
    }
}

fn focused_text(ctx: &Context) -> Option<egui::Id> {
    ctx.memory(|memory| memory.focused())
        .filter(|&id| egui::TextEdit::load_state(ctx, id).is_some())
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let mut deferred = Vec::new();
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        #[cfg(target_os = "macos")]
        let menu_requested = self
            .mac_quit
            .as_ref()
            .is_some_and(mac_quit::QuitMenu::take_request);
        #[cfg(not(target_os = "macos"))]
        let menu_requested = false;
        self.defer_quit(ctx, close_requested, menu_requested, &mut deferred);
        self.tick(ctx);
        let title = self.workspace.as_ref().map_or_else(
            || "NDMS".to_owned(),
            |workspace| {
                format!(
                    "{}{} · NDMS",
                    workspace.title(),
                    if self.dirty() { " *" } else { "" }
                )
            },
        );
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        let mut actions = Vec::new();
        self.shortcuts(ctx, &mut deferred);
        self.draw(ctx, &mut actions);
        actions.extend(deferred);
        for action in actions {
            self.dispatch(action, ctx);
        }
    }

    fn raw_input_hook(&mut self, _ctx: &Context, input: &mut egui::RawInput) {
        self.ime_input = false;
        if !input.focused {
            self.ime_active = false;
        }
        for event in &input.events {
            if let Event::Ime(event) = event {
                self.ime_input = true;
                self.ime_active =
                    matches!(event, ImeEvent::Preedit(preedit) if !preedit.is_empty());
            }
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "recent", &self.recent);
    }

    fn on_exit(&mut self, _graphics: Option<&eframe::glow::Context>) {
        self.playback.replace_project();
        if self.recovery_offer.is_some() {
            return;
        }
        if self.exit_approved {
            if let Some(recovery) = self.recovery.take()
                && let Err(error) = recovery.end_clean()
            {
                eprintln!("Could not close crash recovery cleanly: {error}");
            }
        } else if let Some(workspace) = &self.workspace
            && workspace.session.is_dirty()
            && let Some(recovery) = &mut self.recovery
            && let Err(error) = recovery.autosave(workspace.session.document(), workspace.path())
        {
            eprintln!("Could not snapshot unsaved work during an unexpected exit: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_at(root: &Path) -> std::io::Result<PathBuf> {
        let path = root.join("Current.nota");
        std::fs::create_dir(&path)?;
        std::fs::write(
            path.join("project.json"),
            r#"{"formatVersion":39,"tracks":[{"type":0,"name":"Original","volume":0.5}],"transport":{"bpm":120}}"#,
        )?;
        Ok(path)
    }

    #[test]
    fn save_as_reopens_the_new_gain_and_preserves_undo() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let destination = fixture.path().join("Copy.nota");
        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None);
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );

        assert!(app.save_to(&ctx, &destination, false));
        assert!(!app.dirty());
        let original = ProjectDocument::open(&source)?;
        assert_eq!(original.manifest()["tracks"][0]["volume"], 0.5);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].volume, 0.5);
        assert!(app.dirty());

        app.perform(Transition::Open(destination), &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].volume, 0.25);
        assert!(!app.dirty());
        Ok(())
    }

    #[test]
    fn dirty_desktop_snapshot_recovers_to_a_new_bundle() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let state = fixture.path().join("state");
        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), Some(state.clone()));
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        app.autosave_at = Some(Instant::now());
        app.tick(&ctx);
        assert!(app.dirty());
        drop(app);

        let mut reopened = Desktop::initialize(&ctx, vec![], None, Some(state));
        assert!(matches!(reopened.modal.take(), Some(Modal::Recovery)));
        let destination = fixture.path().join("Recovered.nota");
        reopened.dispatch(
            Action::Transition(Transition::Restore(destination.clone())),
            &ctx,
        );
        assert!(reopened.recovery_offer.is_none());
        assert!(!reopened.dirty());
        assert_eq!(
            reopened.workspace.as_ref().unwrap().song.tracks[0].volume,
            0.25
        );
        assert_eq!(
            ProjectDocument::open(&destination)?.manifest()["tracks"][0]["volume"],
            0.25
        );
        assert_eq!(
            ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
            0.5
        );
        Ok(())
    }

    #[test]
    fn native_quit_and_window_close_require_an_explicit_dirty_decision()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let destination = fixture.path().join("Saved at quit.nota");
        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source), None);
        app.detached = true;
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        let mut intents = Vec::new();
        app.defer_quit(&ctx, false, true, &mut intents);
        app.dispatch(intents.pop().expect("native Quit request"), &ctx);
        let root = egui::ViewportId::ROOT;
        let frame = ctx.run(egui::RawInput::default(), |_| {});
        assert!(
            frame.viewport_output[&root]
                .commands
                .contains(&ViewportCommand::Focus)
        );
        assert!(
            !frame.viewport_output[&root]
                .commands
                .contains(&ViewportCommand::Close)
        );
        assert!(matches!(app.modal, Some(Modal::Changes(Transition::Quit))));

        app.defer_quit(&ctx, true, true, &mut intents);
        let frame = ctx.run(egui::RawInput::default(), |_| {});
        assert!(
            frame.viewport_output[&root]
                .commands
                .contains(&ViewportCommand::CancelClose)
        );
        assert!(intents.is_empty());

        let Some(Modal::Changes(transition)) = app.modal.take() else {
            unreachable!()
        };
        app.finish_save_transition(transition, false, &ctx);
        assert!(matches!(app.modal, Some(Modal::Changes(Transition::Quit))));
        assert!(!app.exit_approved);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].volume, 0.25);

        let Some(Modal::Changes(transition)) = app.modal.take() else {
            unreachable!()
        };
        let saved = app.save_to(&ctx, &destination, false);
        assert!(saved);
        app.finish_save_transition(transition, saved, &ctx);
        assert!(app.exit_approved);
        assert!(!app.dirty());
        assert_eq!(
            ProjectDocument::open(&destination)?.manifest()["tracks"][0]["volume"],
            0.25
        );
        let frame = ctx.run(egui::RawInput::default(), |_| {});
        assert!(
            frame.viewport_output[&root]
                .commands
                .contains(&ViewportCommand::Close)
        );
        Ok(())
    }

    #[test]
    fn unexpected_graceful_exit_preserves_dirty_work_before_the_autosave_interval()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let state = fixture.path().join("state");
        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source), Some(state.clone()));
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        eframe::App::on_exit(&mut app, None);
        drop(app);
        let snapshot = RecoveryStore::new(&state.join("recovery"))
            .discover()?
            .expect("unsaved work snapshot");
        assert_eq!(
            ProjectDocument::open(snapshot.bundle_path())?.manifest()["tracks"][0]["volume"],
            0.25
        );
        Ok(())
    }

    #[test]
    fn compact_mixer_places_named_gain_and_pan_on_separate_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let source = project_at(fixture.path())?;
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = Desktop::initialize(&ctx, vec![], Some(source), None);
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(940.0, 620.0),
                )),
                ..Default::default()
            },
            |ctx| app.draw(ctx, &mut Vec::new()),
        );
        let tree = frame
            .platform_output
            .accesskit_update
            .expect("enabled AX tree");
        let bounds = |label| {
            tree.nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label))
                        .then_some(node.bounds())
                        .flatten()
                })
                .expect("named mixer control with bounds")
        };
        let gain = bounds("Original gain, linear multiplier");
        let pan = bounds("Original pan, left to right");
        let mute = bounds("Mute Original");
        assert!(
            gain.y1 <= pan.y0,
            "gain {gain:?} and pan {pan:?} must not overlap"
        );
        assert!(
            pan.y1 <= mute.y0,
            "pan {pan:?} and mute {mute:?} must not overlap"
        );
        assert!(gain.x0 >= 0.0 && pan.x1 < 940.0 && mute.y1 < 590.0);
        Ok(())
    }

    #[test]
    fn open_failure_preserves_the_current_project_and_edit_history()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let original = project_at(fixture.path())?;
        let future = fixture.path().join("Future.nota");
        let corrupt = fixture.path().join("Corrupt.nota");
        for directory in [&future, &corrupt] {
            std::fs::create_dir(directory)?;
        }
        std::fs::write(future.join("project.json"), r#"{"formatVersion":40}"#)?;
        std::fs::write(corrupt.join("project.json"), b"{broken")?;

        let ctx = Context::default();
        let mut app = Desktop::initialize(&ctx, vec![], Some(original.clone()), None);
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        app.dispatch(
            Action::Commands(vec![Command::SetPan { track, value: 0.5 }]),
            &ctx,
        );
        app.dispatch(Action::Undo, &ctx);
        let expected = app.workspace.as_ref().unwrap().session.stamp();

        for bad_bundle in [future, corrupt] {
            app.dispatch(Action::Transition(Transition::Open(bad_bundle)), &ctx);
            let Some(Modal::Changes(transition @ Transition::Open(_))) = app.modal.take() else {
                panic!("opening another bundle must offer to save or discard edits");
            };
            app.perform(transition, &ctx);
            let workspace = app.workspace.as_ref().unwrap();
            assert_eq!(
                workspace.session.document().root(),
                original.canonicalize()?
            );
            assert_eq!(workspace.session.stamp(), expected);
            assert_eq!(workspace.song.tracks[0].volume, 0.25);
            assert_eq!(workspace.song.tracks[0].pan, 0.0);
            assert!(workspace.session.is_dirty());
            assert!(workspace.session.can_undo());
            assert!(workspace.session.can_redo());
            assert!(app.notice.as_ref().is_some_and(|notice| notice.error));
        }
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().song.tracks[0].pan, 0.5);
        Ok(())
    }
}
