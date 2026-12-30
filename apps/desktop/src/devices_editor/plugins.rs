// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Context, Ui};
use ndms_mcp::{HostRequest, HostRequestError};
use ndms_plugins::PluginDescriptor;
use ndms_plugins::{
    ApprovedBinary, OpenCancellation, PluginError, PluginHost, PluginId, PluginInfo, PluginState,
    StagedBinary,
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, TrackId};

use super::{
    BinarySelection, Card, DeviceEditorEdit, HostedApproval, HostedProcessing, read_hosted_state,
};
use crate::{
    midi_monitor::hosted,
    playback::{SavedState, hosted_loading, installed_worker as worker, same_binary},
    theme,
};

mod binaries;
mod card;
mod editors;
mod follow;
mod lane_learn;
mod live;
mod mcp;
mod picture;
mod presets;
mod project_save;
mod remote;

use project_save::{Capture, Snapshot};

use binaries::BinaryInspector;
use card::{ParameterCard, ViewState};
use hosted::ParameterReading;

const APPROVED: PluginId = PluginId::AppleLowPass;
const WORKER_TIMEOUT: Duration = Duration::from_secs(5);
const LOAD_WAIT: Duration = Duration::from_secs(30);
const PREPARATION_WATCHDOG: Duration = Duration::from_secs(24 * 60 * 60);
const POLL: Duration = Duration::from_millis(100);
/// How often an open window is asked for the moves of its knobs.
const WINDOW_POLL: Duration = Duration::from_millis(20);

#[derive(Default)]
pub(super) struct PluginInspector {
    #[cfg(target_os = "macos")]
    scan: Option<Receiver<Result<Vec<PluginDescriptor>, String>>>,
    #[cfg(target_os = "macos")]
    scan_requested: bool,
    #[cfg(target_os = "macos")]
    catalog: Option<Result<Vec<PluginDescriptor>, String>>,
    editor: Option<ActiveEditor>,
    /// Other open editors, the last one in front.
    behind: Vec<ActiveEditor>,
    /// A hand moved a control in the editor of this device.
    touched: Option<DeviceId>,
    saving: project_save::Saving,
    parameter_job: Option<mcp::parameters::Job>,
    pending_open: Option<(Target, bool)>,
    live: live::Live,
    learn: lane_learn::LaneLearn,
    pub(super) focus: Option<super::HostedFocus>,
    approval: Option<(HostedApproval, HostedProcessing)>,
    pub(super) rack_request: Option<(super::RackHostedRequest, Option<ApprovedBinary>)>,
    pub(super) rack_approved: HashMap<DeviceId, Option<ApprovedBinary>>,
    pub(super) rack_parameters: HashMap<DeviceId, Arc<[ndms_plugins::ParameterInfo]>>,
    pub(super) allowed: HashMap<(u64, DeviceId, PluginId), Option<ApprovedBinary>>,
    binaries: BinaryInspector,
    pictures: picture::Cache,
    preset: Option<presets::Dialog>,
    save_card_pictures: bool,
    notice: Option<(DeviceId, String)>,
    failed_loads: HashMap<DeviceId, FailedLoad>,
    pub(super) playback_facts: HashMap<DeviceId, hosted_loading::CardFacts>,
    pub(super) playback_loads: HashMap<(TrackId, DeviceId), hosted_loading::Status>,
    pub(super) playback_load_action: Option<(
        ndms_session::Stamp,
        TrackId,
        DeviceId,
        hosted_loading::Action,
    )>,
}

struct ActiveEditor {
    target: Target,
    request: SyncSender<HostCommand>,
    events: Receiver<HostEvent>,
    phase: Phase,
    preparation: Option<Preparation>,
    capture: Option<Capture>,
    snapshot: Option<Snapshot>,
    mcp: Option<HostRequest>,
    parameters: ParameterCard,
    claims: Vec<i32>,
    claim_version: u64,
    keys: Vec<ndms_plugins::EditorKeyEvent>,
    follow: follow::Follow,
}

struct Preparation {
    native: bool,
    deadline: Instant,
    cancellation: Option<Arc<OpenCancellation>>,
}

impl Drop for Preparation {
    fn drop(&mut self) {
        if let Some(cancellation) = &self.cancellation {
            cancellation.cancel_preparation();
        }
    }
}

struct FailedLoad {
    target: Target,
    native: bool,
    reason: String,
}

#[derive(Clone)]
struct Target {
    track: TrackId,
    device: DeviceId,
    generation: u64,
    saved: SavedState,
    plugin: PluginId,
    binary: Option<ApprovedBinary>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Opening,
    EditorOpen,
    EditorClosed,
    ParametersOpen,
    ParametersClosed,
    Closing,
    ClosingWindow,
    CaptureFailed,
}

struct EditorRequests {
    commands: Receiver<HostCommand>,
    picture_consent: Arc<AtomicUsize>,
}

enum HostCommand {
    Claims(u64, Vec<i32>),
    /// Report the next parameter that the plug-in's own editor touches.
    Learn,
    Reopen,
    CloseWindow,
    ReadParameters(Vec<u32>),
    SetMidiParameters(BTreeMap<u32, f32>),
    /// Load these settings, or the plug-in's own first ones.
    Restore(u64, Option<PluginState>),
    ReadPreset(SyncSender<Result<PluginState, String>>),
    Capture(Option<Snapshot>, SyncSender<follow::CapturedReply>),
    Snapshot(Option<Snapshot>, SyncSender<project_save::SnapshotResult>),
    Close,
}

enum HostEvent {
    Keys(u64, Vec<ndms_plugins::EditorKeyEvent>),
    Window {
        open: bool,
    },
    Info {
        info: PluginInfo,
        parameter_only: bool,
    },
    Parameters(Vec<(u32, Option<ParameterReading>)>),
    /// The window changed the plug-in, after the counted number of `Restore`.
    Moved(u64, ndms_plugins::EditorMoves),
    Touched(u32),
    EditorUnavailable,
    PictureUnavailable,
    Closed,
    Failed(String),
}

impl ActiveEditor {
    fn parameters_enabled(&self) -> bool {
        matches!(self.target.saved, SavedState::Insert(_))
            && self.capture.is_none()
            && self.mcp.is_none()
            && matches!(
                self.phase,
                Phase::EditorOpen
                    | Phase::EditorClosed
                    | Phase::ParametersOpen
                    | Phase::ParametersClosed
            )
    }

    fn input(
        &mut self,
        ctx: &Context,
        layout: Option<&[Option<i32>]>,
    ) -> Option<Vec<ndms_plugins::EditorKeyEvent>> {
        let visible = self.phase == Phase::EditorOpen;
        let active = layout.filter(|_| visible);
        let requested: Vec<_> = active.into_iter().flatten().flatten().copied().collect();
        if visible {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        if self.capture.is_some() {
            return None;
        }
        if requested != self.claims {
            self.keys.clear();
            let next = self.claim_version.wrapping_add(1);
            if self
                .request
                .try_send(HostCommand::Claims(next, requested.clone()))
                .is_ok()
            {
                self.claim_version = next;
                self.claims = requested;
            }
            return None;
        }
        active.map(|_| std::mem::take(&mut self.keys))
    }

    fn show_settings(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
        mut view: ViewState,
    ) -> Option<super::HostedFocus> {
        if ui.button(loc("Unload plug-in parameters"))
            .on_hover_text(loc("Close this editor and its separate plug-in process. The project keeps the settings."))
            .clicked()
        {
            self.unload();
            ui.ctx().request_repaint();
            return None;
        }
        if !view.full {
            return None;
        }
        let target = self.target.midi_device();
        let learn = self.parameters_enabled() && session.is_some();
        let focus = self.parameters.show(
            ui,
            &mut view,
            &self.request,
            learn.then_some(target),
            session.map(|session| (session, target)),
        );
        // The plug-in hears the knob in the same frame.
        self.flush();
        view.store(ui);
        focus
    }

    fn parameter_window(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
    ) -> Option<super::HostedFocus> {
        let name = &self.parameters.info.as_ref()?.descriptor.name;
        let mut open = true;
        let mut focus = None;
        egui::Window::new(format!("{name} · Parameters"))
            .id(egui::Id::new((
                "plugin-parameters",
                self.target.generation,
                self.target.device,
            )))
            .open(&mut open)
            .collapsible(false)
            .default_width(460.0)
            .vscroll(true)
            .show(ctx, |ui| {
                if self.capture.is_some() {
                    ui.spinner();
                    ui.label("Reading plug-in settings for project save…");
                    return;
                }
                ui.label(theme::secondary("Project Save includes these settings."));
                let mut view = ViewState::load(ui);
                view.full = true;
                focus = self.show_settings(ui, Some(session), view);
            });
        if !open && self.phase == Phase::ParametersOpen {
            self.phase = Phase::ParametersClosed;
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        focus
    }
}

impl super::DeviceEditor {
    pub(crate) fn set_plugin_preferences(&mut self, settings: &crate::settings::Settings) {
        self.plugins.binaries.store = Arc::clone(&settings.plugin_catalog);
        let enabled = settings.current.save_plugin_card_pictures;
        if self.plugins.save_card_pictures && !enabled {
            for editor in self.plugins.editors() {
                let consent = &editor.parameters.picture_consent;
                if consent.load(Ordering::Acquire) % 2 != 0 {
                    consent.fetch_add(1, Ordering::Release);
                }
            }
        }
        self.plugins.save_card_pictures = enabled;
    }

    /// The open editor on the selected track, for a controller's parameter pages.
    pub(crate) fn hosted_midi_surface(
        &self,
        session: &ProjectSession,
    ) -> Option<hosted::Surface<'_>> {
        self.hosted_automation_surface(session)
            .filter(|surface| surface.device.track != TrackId::MASTER)
    }

    pub(crate) fn hosted_automation_surface(
        &self,
        session: &ProjectSession,
    ) -> Option<hosted::Surface<'_>> {
        self.editor_surface(session, self.plugins.editor.as_ref()?)
    }

    fn editor_surface<'a>(
        &self,
        session: &ProjectSession,
        editor: &'a ActiveEditor,
    ) -> Option<hosted::Surface<'a>> {
        editor
            .target
            .matches(session, &self.plugins.binaries, &self.plugins.rack_approved)
            .then_some(())?;
        editor.parameters_enabled().then_some(())?;
        editor.parameters.midi_surface(editor.target.midi_device())
    }

    /// The control that hardware or a phone moves. Nota begins an automation write there, and the
    /// arrangement shows its lane (ControlApplier.cs:231-254, ControlParams.cs:97-121,
    /// ArrangementView.Automation.cs:158).
    fn moved_control(
        &self,
        session: &ProjectSession,
        edit: &hosted::Edit,
    ) -> Option<super::HostedFocus> {
        let surfaces = self.hosted_midi_surfaces(session)?;
        let device = edit.address.device;
        let surface = surfaces.iter().find(|surface| surface.device == device)?;
        surface.value(edit)?;
        Some(super::HostedFocus {
            stamp: session.stamp(),
            track: device.track,
            device: device.id,
            plugin: device.plugin,
            parameter: edit.address.parameter,
            name: surface.parameter(edit.address)?.name.clone(),
            normalized: edit.normalized,
        })
    }

    pub(crate) fn stage_hosted_midi(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        edits: Vec<hosted::Edit>,
    ) {
        let mut moved = edits.iter().rev();
        if let Some(focus) = moved.find_map(|edit| self.moved_control(session, edit)) {
            self.plugins.focus = Some(focus);
        }
        let now = Instant::now();
        for edit in &edits {
            if !self.record_playing(session, edit) {
                self.move_playing(session, edit, now);
            }
        }
        let plugins = &mut self.plugins;
        for editor in plugins.editor.iter_mut().chain(&mut plugins.behind) {
            if !editor.parameters_enabled()
                || !editor
                    .target
                    .matches(session, &plugins.binaries, &plugins.rack_approved)
            {
                continue;
            }
            for edit in &edits {
                editor
                    .parameters
                    .stage_midi(editor.target.midi_device(), *edit);
            }
            if !editor.flush() {
                ctx.request_repaint_after(Duration::from_millis(10));
            }
        }
    }

    pub(crate) fn editor_input(
        &mut self,
        ctx: &Context,
        layout: Option<&[Option<i32>]>,
    ) -> Option<Vec<ndms_plugins::EditorKeyEvent>> {
        let plugins = &mut self.plugins;
        let mut keys = None;
        // Any of the windows can have the keyboard.
        for editor in plugins.editor.iter_mut().chain(&mut plugins.behind) {
            if let Some(mut pressed) = editor.input(ctx, layout) {
                keys.get_or_insert_with(Vec::new).append(&mut pressed);
            }
        }
        keys
    }
}

impl super::RackHostedRequest {
    pub(crate) fn activation_command(self) -> Command {
        let edit = RackEdit::ActivateHostedChild {
            chain: self.address.chain,
            slot: self.address.slot,
            plugin_id: self.plugin,
        };
        match self.address.drum {
            Some(outer_chain) => Command::EditNestedDrumRack {
                rack: self.rack,
                outer_chain,
                edit,
            },
            None => Command::EditRack {
                rack: self.rack,
                edit,
            },
        }
    }
}

impl PluginInspector {
    fn effect_approval(&self, plugin: PluginId) -> Option<Option<ApprovedBinary>> {
        self.rack_approval(plugin, false)
    }

    fn rack_approval(&self, plugin: PluginId, instrument: bool) -> Option<Option<ApprovedBinary>> {
        if !instrument && cfg!(target_os = "macos") && plugin == APPROVED {
            return Some(None);
        }
        self.binaries
            .approved(plugin)
            .filter(|_| self.binaries.instrument(plugin) == Some(instrument))
            .map(|binary| Some(binary.clone()))
    }

    /// An open editor reports the current list. Playback keeps the list from its last start.
    pub(super) fn rack_parameters(
        &self,
        device: DeviceId,
    ) -> Option<&[ndms_plugins::ParameterInfo]> {
        self.editor_on(device)
            .and_then(|editor| editor.parameters.info.as_ref())
            .map(|info| info.parameters.as_slice())
            .or_else(|| self.rack_parameters.get(&device).map(AsRef::as_ref))
    }

    pub(super) fn plugin_name(&self, plugin: PluginId) -> Option<&str> {
        self.binaries.name(plugin)
    }

    pub(super) fn show_rack_effect(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        request: super::RackHostedRequest,
        bypassed: bool,
    ) {
        match session.rack_hosted_id(request.rack, request.address) {
            Some(device) => self.with_editor(device, |plugins| {
                plugins.show_rack_child(ui, session, request, Some(device), bypassed);
            }),
            None => self.show_rack_child(ui, session, request, None, bypassed),
        }
    }

    fn show_rack_child(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        mut request: super::RackHostedRequest,
        device: Option<DeviceId>,
        bypassed: bool,
    ) {
        let plugin = request.plugin;
        let approved = device.and_then(|id| self.rack_approved.get(&id));
        let instrument = request.address.slot.is_none();
        let binary = self.rack_approval(plugin, instrument);
        if binary.is_none() && approved.is_none() {
            ui.label(theme::secondary(
                "Review the plug-in binary to enable processing.",
            ));
            self.binaries
                .choose_for_device(ui, session, request.track, plugin);
            return;
        }
        let approved_binary = approved
            .zip(binary.as_ref())
            .is_some_and(|(approved, binary)| same_binary(approved.as_ref(), binary.as_ref()));
        if !approved_binary || bypassed {
            let label = match (approved_binary, instrument) {
                (true, true) => "Enable instrument",
                (true, false) => "Enable effect",
                (false, _) => "Allow this plug-in to process audio",
            };
            if ui
                .add_enabled(binary.is_some(), egui::Button::new(label))
                .clicked()
                && let Some(binary) = binary.clone()
            {
                request.enabled = true;
                self.rack_request = Some((request, binary));
                ui.ctx().request_repaint();
            }
        }
        if approved.is_some() && ui.button(loc("Revoke processing approval")).clicked() {
            request.enabled = false;
            self.rack_request = Some((request, None));
            ui.ctx().request_repaint();
        }
        if let Some(device) = device
            && let Some(status) = self.playback_loads.get(&(request.track, device))
            && let Some(action) = status.show(ui, instrument)
        {
            self.playback_load_action = Some((request.stamp, request.track, device, action));
            ui.ctx().request_repaint();
        }
        let Some(device) = device else {
            return;
        };
        let Some(leaf) = session.hosted_rack_child(request.track, request.rack, device, plugin)
        else {
            return;
        };
        let Some(binary) = binary.filter(|_| approved_binary && supports_native_editor(plugin))
        else {
            return;
        };
        let target = Target {
            track: request.track,
            device,
            plugin,
            generation: request.stamp.generation,
            saved: SavedState::Rack {
                rack: request.rack,
                bytes: leaf.state,
            },
            binary,
        };
        if !target.matches(session, &self.binaries, &self.rack_approved) {
            return;
        }
        self.show_editor_notice(ui, device);
        if self.show_load_failure(ui, session, device) {
            return;
        }
        if self.editor.is_some() {
            self.show_editor_controls(ui, session, plugin, ViewState::default());
        } else if open_editor_button(ui, self.pending_open.is_none()) {
            self.pending_open = Some((target, true));
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn revoke_rack_editor(&mut self, device: DeviceId) {
        self.rack_approved.remove(&device);
        self.failed_loads.remove(&device);
        if self
            .pending_open
            .as_ref()
            .is_some_and(|(target, _)| target.device == device)
        {
            self.pending_open = None;
        }
        self.close_editor(device);
    }

    pub(super) fn take_approval(&mut self) -> Option<(HostedApproval, HostedProcessing)> {
        self.approval.take().filter(|(approval, _)| {
            same_binary(
                approval.binary.as_ref(),
                self.binaries.approved(approval.plugin_id),
            )
        })
    }

    pub(super) fn confirm_processing(&mut self, approval: &HostedApproval) {
        self.allowed.insert(
            (
                approval.stamp.generation,
                approval.device,
                approval.plugin_id,
            ),
            approval.binary.clone(),
        );
    }

    pub(super) fn processing_allowed(&self, session: &ProjectSession, card: Card<'_>) -> bool {
        let Some(plugin) = plugin_id(card) else {
            return false;
        };
        let permission = self
            .allowed
            .get(&(session.stamp().generation, card.id, plugin));
        match (permission, self.binaries.approved(plugin)) {
            (Some(None), None) => plugin == APPROVED,
            (Some(Some(approved)), Some(current)) => approved.same_approval(current),
            _ => false,
        }
    }

    pub(super) fn take_binary_selection_request(
        &mut self,
    ) -> Option<(BinarySelection, Option<std::path::PathBuf>)> {
        self.binaries.take_request()
    }

    pub(super) fn open_inserted(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        device: DeviceId,
        plugin: PluginId,
    ) -> bool {
        supports_native_editor(plugin)
            && self
                .browser_catalog(session.stamp().generation)
                .iter()
                .any(|item| item.id == plugin)
            && self.queue_editor(session, track, device, plugin, true)
    }

    pub(super) fn show_master_parameters(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        card: Card<'_>,
    ) {
        let Some(plugin) = plugin_id(card) else {
            return;
        };
        if self.effect_approval(plugin).is_none() {
            return;
        }
        self.with_editor(card.id, |plugins| {
            plugins.show_master_controls(ui, session, card, plugin);
        });
    }

    fn show_master_controls(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        card: Card<'_>,
        plugin: PluginId,
    ) {
        self.show_editor_notice(ui, card.id);
        if self.show_load_failure(ui, session, card.id) {
            return;
        }
        if self.editor.is_some() {
            let mut view = ViewState::load(ui);
            view.full = true;
            self.show_editor_controls(ui, session, plugin, view);
        } else if ui
            .add_enabled(
                self.pending_open.is_none(),
                egui::Button::new("Load plug-in parameters"),
            )
            .clicked()
            && self.queue_editor(session, TrackId::MASTER, card.id, plugin, false)
        {
            ui.ctx().request_repaint();
        }
    }

    fn queue_editor(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        device: DeviceId,
        plugin: PluginId,
        native: bool,
    ) -> bool {
        if self.editor_on(device).is_some() || self.pending_open.is_some() {
            return false;
        }
        let Some((index, value)) = super::parameter_device(session, track, device, plugin) else {
            return false;
        };
        let card = Card {
            id: device,
            stage: if index.is_some() {
                DeviceKind::Audio
            } else {
                DeviceKind::Instrument
            },
            slot: index.unwrap_or_default(),
            value,
        };
        let binary = self.binaries.approved(plugin).cloned();
        match Target::from_card(session, track, card, plugin, binary) {
            Ok(target) if target.matches(session, &self.binaries, &self.rack_approved) => {
                self.pending_open = Some((target, native));
                true
            }
            Ok(_) => false,
            Err(error) => {
                self.notice = Some((device, error));
                false
            }
        }
    }

    pub(super) fn can_review_discovered_plugins(&self) -> bool {
        self.binaries.can_choose()
    }

    pub(super) fn select_discovered_plugin(
        &mut self,
        session: &ProjectSession,
        format: ndms_plugins::BinaryFormat,
        path: std::path::PathBuf,
    ) {
        self.binaries.select_discovered(session, format, path);
    }

    pub(super) fn select_registered_unit(
        &mut self,
        session: &ProjectSession,
        unit: ndms_plugins::RegisteredUnit,
    ) {
        self.binaries.select_registered(session, unit);
    }

    pub(super) fn review_discovered_plugins(
        &mut self,
        ui: &mut Ui,
        lang: crate::settings::Language,
        roots: impl FnOnce() -> crate::settings::plugin_scan::Roots,
        log_dir: Option<std::path::PathBuf>,
    ) -> Option<crate::settings::plugin_scan::Roots> {
        self.binaries.review(ui, None, None, true);
        self.binaries.show_inventory(ui, lang, roots, log_dir)
    }

    pub(super) fn cancel_plugin_inventory(&mut self) {
        self.binaries.cancel_inventory();
    }

    pub(super) fn set_binary_candidate(
        &mut self,
        request: BinarySelection,
        candidate: Result<StagedBinary, String>,
        session: Option<&ProjectSession>,
    ) {
        self.binaries.set_candidate(request, candidate, session);
    }

    pub(super) fn poll(&mut self, ctx: &Context, session: Option<&ProjectSession>) {
        if self.editors().all(|editor| editor.capture.is_none()) {
            self.binaries.poll(ctx, session);
        }
        let generation = session.map(|session| session.stamp().generation);
        self.allowed
            .retain(|(approved, _, _), _| Some(*approved) == generation);
        if self
            .approval
            .as_ref()
            .is_some_and(|(approval, _)| Some(approval.stamp.generation) != generation)
        {
            self.approval = None;
        }

        #[cfg(target_os = "macos")]
        if std::mem::take(&mut self.scan_requested) {
            self.catalog = None;
            match scan_plugins() {
                Ok(receiver) => self.scan = Some(receiver),
                Err(error) => self.catalog = Some(Err(error)),
            }
        }

        self.failed_loads.retain(|_, failure| {
            session.is_some_and(|session| {
                failure
                    .target
                    .matches(session, &self.binaries, &self.rack_approved)
            })
        });
        if let Some((target, native_first)) = self
            .pending_open
            .take_if(|(target, _)| !self.live.moved(target.device))
            && self.editor_on(target.device).is_none()
            && let Some(session) = session
                .filter(|session| target.matches(session, &self.binaries, &self.rack_approved))
        {
            self.failed_loads.remove(&target.device);
            let capture = self.save_card_pictures
                && native_first
                && matches!(target.saved, SavedState::Insert(_));
            match start_editor(ctx, session, target.clone(), native_first, capture) {
                Ok(editor) => {
                    self.add_editor(editor);
                    self.notice = None;
                }
                Err(reason) => self.record_load_failure(target, native_first, reason),
            }
        }

        #[cfg(target_os = "macos")]
        if let Some(receiver) = &self.scan {
            match receiver.try_recv() {
                Ok(result) => {
                    self.catalog = Some(result);
                    self.scan = None;
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(POLL),
                Err(TryRecvError::Disconnected) => {
                    self.catalog = Some(Err("The plug-in scanner stopped.".into()));
                    self.scan = None;
                }
            }
        }

        self.poll_editors(ctx, session);
    }

    /// Follow the editor in front.
    fn poll_editor(&mut self, ctx: &Context, session: Option<&ProjectSession>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let current = session.filter(|session| {
            let same = |editor: &ActiveEditor| {
                editor
                    .target
                    .matches(session, &self.binaries, &self.rack_approved)
            };
            same(editor) || editor.follow_project(session) && same(editor)
        });
        let Some(session) =
            current.filter(|_| !(editor.mcp.as_ref()).is_some_and(HostRequest::is_cancelled))
        else {
            if let Some(session) = session {
                editor.finish_mcp(Err(HostRequestError::Disconnected), session.stamp());
            }
            self.notice = Some((
                editor.target.device,
                "The project or saved device state changed. Plug-in editing ended.".into(),
            ));
            self.editor = None;
            return;
        };
        if editor.phase == Phase::CaptureFailed {
            return;
        }
        if editor.phase == Phase::ParametersOpen
            && let Some(focus) = editor.parameter_window(ctx, session)
        {
            self.focus = Some(focus);
        }
        let turns = editor.parameters.take_turns();
        if !editor.flush() {
            ctx.request_repaint_after(Duration::from_millis(10));
        }
        self.follow_turns(session, turns);
        self.poll_editor_event(ctx, session);
        self.poll_unload();
    }

    fn poll_editor_event(&mut self, ctx: &Context, session: &ProjectSession) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let device = editor.target.device;
        let stamp = session.stamp();
        let event = editor.events.try_recv();
        if let Ok(event) = &event {
            editor.finish_mcp_event(event, stamp);
        }
        match event {
            Ok(HostEvent::Keys(version, keys)) => {
                if editor.claim_version == version {
                    if !keys.is_empty() {
                        self.touched = Some(device);
                    }
                    editor.keys = keys;
                }
                ctx.request_repaint();
            }
            Ok(HostEvent::Moved(epoch, moves)) => {
                self.window_moved(session, epoch, &moves);
                ctx.request_repaint();
            }
            Ok(HostEvent::Window { open }) => {
                ctx.request_repaint();
                if !open {
                    // Some plug-ins change settings without a report.
                    self.live.settings_changed(&editor.target, false);
                }
                // An editor can queue Reopen before we see the previous window close.
                if !open && editor.phase == Phase::Opening {
                    return;
                }
                if !open {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                if editor.phase != Phase::Closing {
                    editor.phase = if open {
                        Phase::EditorOpen
                    } else {
                        Phase::EditorClosed
                    };
                }
            }
            Ok(HostEvent::Info {
                info,
                parameter_only,
            }) => {
                if let Some(mut preparation) = editor.preparation.take() {
                    preparation.cancellation = None;
                }
                editor.parameters.info = Some(info);
                if parameter_only && editor.phase == Phase::Opening {
                    editor.phase = if cfg!(target_os = "linux") {
                        // Parameter-only workers never receive access to the X display.
                        Phase::ParametersClosed
                    } else {
                        Phase::EditorClosed
                    };
                }
                ctx.request_repaint();
            }
            Ok(HostEvent::Parameters(values)) => {
                editor.parameters.receive(values);
                ctx.request_repaint();
            }
            Ok(HostEvent::Touched(parameter)) => {
                self.learn.touched = Some((editor.target.learn(), parameter));
                ctx.request_repaint();
            }
            Ok(HostEvent::EditorUnavailable) => {
                if editor.phase == Phase::Opening {
                    // Keep the approved instance and any unsaved edits when attachment fails.
                    editor.phase = Phase::ParametersOpen;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                ctx.request_repaint();
            }
            Ok(HostEvent::PictureUnavailable) => {
                self.notice = Some((
                    device,
                    "The plug-in did not provide a card picture. Its settings can still be saved."
                        .into(),
                ));
                ctx.request_repaint();
            }
            Ok(HostEvent::Closed) => {
                self.editor = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Ok(HostEvent::Failed(error)) => {
                self.editor_failed(device, error);
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Err(TryRecvError::Empty) => ctx.request_repaint_after(POLL),
            Err(TryRecvError::Disconnected) => {
                editor.finish_mcp(Err(HostRequestError::Failed), stamp);
                self.editor_failed(device, "The plug-in editor stopped.".into());
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
    }

    fn record_load_failure(&mut self, target: Target, native: bool, reason: String) {
        self.failed_loads.insert(
            target.device,
            FailedLoad {
                target,
                native,
                reason,
            },
        );
    }

    fn give_up_loading(&mut self, stamp: ndms_session::Stamp) {
        let Some(mut editor) = self.editor.take() else {
            return;
        };
        let Some(preparation) = editor.preparation.take() else {
            self.editor = Some(editor);
            return;
        };
        editor.finish_mcp(Err(HostRequestError::Failed), stamp);
        self.record_load_failure(
            editor.target,
            preparation.native,
            "The plug-in load was skipped. Saved settings were retained.".into(),
        );
    }

    fn editor_failed(&mut self, device: DeviceId, error: String) {
        if let Some(editor) = &self.editor
            && let Some(preparation) = &editor.preparation
        {
            self.record_load_failure(editor.target.clone(), preparation.native, error);
            self.editor = None;
            return;
        }
        self.notice = Some((device, error));
        if let Some(editor) = self
            .editor
            .as_mut()
            .filter(|editor| editor.capture.is_some())
        {
            editor.phase = Phase::CaptureFailed;
        } else {
            self.editor = None;
        }
    }

    pub(super) fn browser_catalog(&self, generation: u64) -> Vec<PluginDescriptor> {
        let found = self.binaries.browser_catalog(generation);
        #[cfg(target_os = "macos")]
        {
            let unit = self
                .catalog
                .as_ref()
                .and_then(|scan| scan.as_ref().ok())
                .and_then(|items| items.iter().find(|plugin| plugin.id == APPROVED));
            found.chain(unit).cloned().collect()
        }
        #[cfg(not(target_os = "macos"))]
        found.cloned().collect()
    }

    pub(super) fn catalog(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        index: usize,
        visibility: &crate::settings::plugin_visibility::Visibility,
        commands: &mut Vec<Command>,
    ) {
        self.binaries
            .catalog(ui, session, track, index, visibility, commands);
        #[cfg(target_os = "macos")]
        ui.collapsing(loc("Apple Lowpass (Audio Unit)"), |ui| {
            if ui
                .add_enabled(self.scan.is_none(), egui::Button::new("Scan Apple Lowpass"))
                .clicked()
            {
                self.scan_requested = true;
                ui.ctx().request_repaint();
            }
            if self.scan.is_some() {
                ui.spinner();
            }
            match &self.catalog {
                Some(Ok(items)) => {
                    if !visibility.enabled(APPROVED) {
                        return;
                    }
                    if let Some(plugin) = items.iter().find(|plugin| plugin.id == APPROVED) {
                        if ui.button(format!("Add {}", plugin.name)).clicked() {
                            commands.push(Command::InsertNamedHostedPlugin {
                                track,
                                index: Some(index),
                                plugin_id: APPROVED,
                                name: plugin.name.clone(),
                            });
                        }
                    } else {
                        ui.label(theme::secondary("Apple Lowpass was not found."));
                    }
                }
                Some(Err(error)) => {
                    ui.label(egui::RichText::new(error).color(theme::role("Warning")));
                }
                None => {}
            }
        });
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        card: Card<'_>,
        modular_small: Option<bool>,
        commands: &mut Vec<Command>,
    ) {
        if let Some(plugin) = plugin_id(card) {
            self.with_editor(card.id, |plugins| {
                plugins.show_card(ui, session, track, card, plugin, modular_small, commands);
            });
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the card's own drawing, split only for its editor"
    )]
    fn show_card(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        card: Card<'_>,
        plugin: PluginId,
        modular_small: Option<bool>,
        commands: &mut Vec<Command>,
    ) {
        let backdrop = picture::Backdrop::begin(ui, card.value["preview"].as_str());
        let mut full_picture_bottom = None;
        (|| {
            let binary = self.binaries.approved(plugin).cloned();
            let current = self.editor.as_ref().filter(|editor| {
                editor.target.device == card.id
                    && editor
                        .target
                        .matches(session, &self.binaries, &self.rack_approved)
            });
            let info = current.and_then(|editor| editor.parameters.info.as_ref());
            let descriptor = info.map(|info| &info.descriptor).or_else(|| {
                self.binaries
                    .browser_catalog(session.stamp().generation)
                    .find(|item| item.id == plugin)
            });
            #[cfg(target_os = "macos")]
            let descriptor = descriptor.or_else(|| {
                self.catalog
                    .as_ref()
                    .and_then(|catalog| catalog.as_ref().ok())
                    .and_then(|catalog| catalog.iter().find(|item| item.id == plugin))
            });
            let facts = self
                .playback_facts
                .get(&card.id)
                .copied()
                .filter(|_| self.processing_allowed(session, card))
                .or_else(|| info.map(hosted_loading::CardFacts::from));
            card::info(ui, plugin, descriptor, facts);
            let info_bottom = backdrop.as_ref().map(|picture| picture.bottom(ui));
            let full = modular_small.map_or_else(|| ViewState::load(ui).full, |small| !small);
            full_picture_bottom = info_bottom.filter(|_| full);
            if card.stage == DeviceKind::Audio
                && matches!(plugin, PluginId::Vst2(_) | PluginId::Vst3(_))
            {
                let supported =
                    descriptor.is_some_and(|item| !item.instrument && item.sidechain.is_some());
                super::sidechain::hosted(ui, session, track, card, supported, full, commands);
            }
            if plugin.binary_format().is_some() && binary.is_none() {
                ui.label(theme::secondary(
                    "Plug-in unavailable. Saved state is retained.",
                ));
                self.binaries.choose_for_device(ui, session, track, plugin);
                return;
            }
            if self
                .binaries
                .instrument(plugin)
                .is_some_and(|instrument| instrument != (card.stage == DeviceKind::Instrument))
            {
                ui.label(theme::secondary(
                    "This plug-in does not match the selected device type.",
                ));
                self.binaries.choose_for_device(ui, session, track, plugin);
                return;
            }
            let processing = if self.processing_allowed(session, card) {
                ui.label(theme::secondary(
                    "Processing allowed for this project session.",
                ));
                ui.button("Revoke processing approval")
                    .clicked()
                    .then_some(HostedProcessing::Revoke)
            } else {
                ui.label(theme::secondary(if card.stage == DeviceKind::Instrument {
                    "Without approval, this instrument stays silent."
                } else {
                    "Without approval, audio passes through this effect."
                }));
                if card.value["bypassed"] == true
                    && ui.button("Allow and enable this plug-in")
                        .on_hover_text("Allow audio processing for this device in this project session and turn off bypass.")
                        .clicked()
                {
                    Some(HostedProcessing::AllowAndEnable)
                } else {
                    ui.button(if plugin == APPROVED {
                        "Allow Apple Lowpass processing"
                    } else {
                        "Allow this plug-in to process audio"
                    }).clicked().then_some(HostedProcessing::Allow)
                }
            };
            if let Some(processing) = processing {
                self.approval = Some((
                    HostedApproval {
                        stamp: session.stamp(),
                        track,
                        device: card.id,
                        plugin_id: plugin,
                        binary: binary.clone(),
                    },
                    processing,
                ));
                ui.ctx().request_repaint();
            }
            self.show_editor_notice(ui, card.id);
            if let Some(status) = self.playback_loads.get(&(track, card.id)) {
                if let Some(action) = status.show(ui, card.stage == DeviceKind::Instrument) {
                    self.playback_load_action = Some((session.stamp(), track, card.id, action));
                    ui.ctx().request_repaint();
                }
                if matches!(status, hosted_loading::Status::Failed(_)) {
                    self.binaries.choose_for_device(ui, session, track, plugin);
                }
                // Keep an already-open editor's controls accessible while playback prepares.
                if current.is_none() && !matches!(status, hosted_loading::Status::Ready) {
                    return;
                }
            }
            if self.show_load_failure(ui, session, card.id) {
                return;
            }
            self.preset_controls(ui, session, track, card, plugin);
            let mut view = ViewState::load(ui);
            if let Some(small) = modular_small {
                view.full = !small;
            } else if ui
                .button(if view.full {
                    "Compact card"
                } else {
                    "Full card"
                })
                .clicked()
            {
                view.full = !view.full;
                view.store(ui);
            }
            if modular_small.is_none() {
                super::row::remember_plugin_size(ui, card.id, view.full);
            }
            full_picture_bottom = info_bottom.filter(|_| view.full);
            if self.editor.is_some() {
                self.show_editor_controls(ui, session, plugin, view);
            } else {
                if view.full {
                    ui.label(theme::secondary(loc(
                        "Load plug-in parameters to learn MIDI controls. Learned controls also work while the plug-in plays without its editor.",
                    )));
                }
                if facts.is_none() {
                    ui.label(theme::secondary(
                        "Load parameters to see the count and latency.",
                    ));
                }
                let needs_state = !card.value["state"].is_string();
                let parameters = (view.full || facts.is_none() || needs_state)
                    && ui.button(loc("Load plug-in parameters"))
                    .on_hover_text(loc("Start the approved plug-in to read its parameters without enabling audio processing."))
                    .clicked();
                let native = supports_native_editor(plugin)
                    && open_editor_button(ui, self.pending_open.is_none());
                if !parameters && !native {
                    return;
                }
                if self.queue_editor(session, track, card.id, plugin, native) {
                    ui.ctx().request_repaint();
                }
            }
        })();
        if let Some(backdrop) = backdrop {
            let bottom = full_picture_bottom.unwrap_or_else(|| backdrop.bottom(ui));
            backdrop.paint(ui, &mut self.pictures, session, card.id, bottom);
        }
    }

    fn show_editor_notice(&self, ui: &mut Ui, device: DeviceId) {
        if let Some((_, message)) = self.notice.as_ref().filter(|(id, _)| *id == device) {
            ui.label(egui::RichText::new(message).color(theme::role("Warning")));
        }
    }

    fn show_load_failure(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        device: DeviceId,
    ) -> bool {
        let Some(failure) = self.failed_loads.get(&device).filter(|failure| {
            failure
                .target
                .matches(session, &self.binaries, &self.rack_approved)
        }) else {
            return false;
        };
        ui.colored_label(theme::role("Warning"), "Plug-in couldn't load.");
        ui.label(theme::secondary(&failure.reason));
        if ui
            .add_enabled(
                self.editor.is_none() && self.pending_open.is_none(),
                egui::Button::new(loc("Try again")),
            )
            .clicked()
        {
            self.pending_open = Some((failure.target.clone(), failure.native));
            ui.ctx().request_repaint();
        }
        true
    }

    fn show_editor_controls(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        plugin: PluginId,
        view: ViewState,
    ) {
        if let Some(editor) = self.editor.as_mut() {
            if editor.capture.is_some() {
                ui.spinner();
                ui.label(theme::secondary(
                    "Reading plug-in settings for project save…",
                ));
                return;
            }
            match editor.phase {
                Phase::CaptureFailed => {
                    if ui
                        .button("Dismiss editor and discard its unsaved settings")
                        .clicked()
                    {
                        self.editor = None;
                        self.notice = None;
                    }
                }
                Phase::Opening if editor.preparation.is_some() => {
                    let preparation = editor.preparation.as_mut().expect("loading editor");
                    let now = Instant::now();
                    if now >= preparation.deadline {
                        ui.colored_label(theme::role("Warning"), "Plug-in isn't responding.");
                        if ui.button(loc("Keep waiting")).clicked() {
                            preparation.deadline = now + LOAD_WAIT;
                            ui.ctx().request_repaint();
                        }
                    } else {
                        ui.spinner();
                        ui.label(theme::secondary("Loading plug-in…"));
                    }
                    let label = if now >= preparation.deadline {
                        "Give up"
                    } else {
                        "Cancel"
                    };
                    if ui.button(label).clicked() {
                        self.give_up_loading(session.stamp());
                        ui.ctx().request_repaint();
                    }
                }
                Phase::Opening => {
                    ui.spinner();
                    ui.label(theme::secondary("Opening isolated editor…"));
                    if ui.button(loc("Cancel")).clicked()
                        && editor.request.try_send(HostCommand::Close).is_ok()
                    {
                        editor.phase = Phase::Closing;
                    }
                }
                Phase::Closing | Phase::ClosingWindow => {
                    ui.spinner();
                    ui.label(theme::secondary("Closing editor…"));
                }
                _ if editor.unloading() => {
                    ui.spinner();
                    ui.label(theme::secondary("Closing editor…"));
                }
                Phase::ParametersOpen => {
                    if ui.button(loc("Close editor")).clicked() {
                        editor.phase = Phase::ParametersClosed;
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                }
                Phase::EditorOpen | Phase::EditorClosed | Phase::ParametersClosed => {
                    ui.label(theme::secondary("Project Save includes these settings."));
                    let consent = &editor.parameters.picture_consent;
                    let mut keep = consent.load(Ordering::Acquire) % 2 != 0;
                    // X11 requires isolated backing before the editor is mapped.
                    let can_arm = if cfg!(target_os = "linux") {
                        editor.phase == Phase::EditorClosed && supports_native_editor(plugin)
                    } else {
                        cfg!(any(target_os = "macos", windows)) && editor.phase == Phase::EditorOpen
                    };
                    if matches!(editor.target.saved, SavedState::Insert(_))
                        && editor.phase != Phase::ParametersClosed
                        && (can_arm || keep)
                        && ui.add_enabled(editor.capture.is_none(),
                            egui::Checkbox::new(&mut keep, "Save a card picture on close"))
                            .on_hover_text(concat!(
                                "Include a picture of this plug-in window with its settings in the project and its history. ",
                                "The picture may show private names or paths. Applies to this editor session. Set the default in Plug-ins preferences."
                            ))
                            .changed()
                    {
                        // A quick off/on invalidates a pending picture even if the command queue is full.
                        consent.fetch_add(1, Ordering::Release);
                    }
                    if cfg!(target_os = "linux")
                        && editor.phase == Phase::EditorOpen
                        && !keep
                        && matches!(editor.target.saved, SavedState::Insert(_))
                    {
                        ui.small(loc("To save a card picture on X11, close the editor and enable capture before reopening it."));
                    }
                    let window_command = match editor.phase {
                        Phase::EditorOpen => Some((
                            "Close editor",
                            HostCommand::CloseWindow,
                            Phase::ClosingWindow,
                        )),
                        Phase::EditorClosed if supports_native_editor(plugin) => {
                            Some(("Open editor", HostCommand::Reopen, Phase::Opening))
                        }
                        _ => None,
                    };
                    if let Some((label, command, pending)) = window_command
                        && ui.button(label).clicked()
                        && editor.request.try_send(command).is_ok()
                    {
                        editor.phase = pending;
                        return;
                    }
                    if editor.phase == Phase::ParametersClosed
                        && ui.button(loc("Open editor")).clicked()
                    {
                        editor.phase = Phase::ParametersOpen;
                        ui.ctx().request_repaint();
                        return;
                    }
                    let current =
                        editor
                            .target
                            .matches(session, &self.binaries, &self.rack_approved);
                    if let Some(focus) = editor.show_settings(ui, current.then_some(session), view)
                    {
                        self.focus = Some(focus);
                    }
                }
            }
        }
    }

    // Linux keeps the card's explicit Open editor action for X11 access.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) fn open_from_mixer(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        card: Card<'_>,
    ) {
        if let Some(plugin) = plugin_id(card)
            && supports_native_editor(plugin)
            && self.processing_allowed(session, card)
            && self
                .binaries
                .instrument(plugin)
                .is_none_or(|instrument| instrument == (card.stage == DeviceKind::Instrument))
        {
            self.queue_editor(session, track, card.id, plugin, true);
        }
    }
}

fn open_editor_button(ui: &mut Ui, enabled: bool) -> bool {
    ui.add_enabled(enabled, egui::Button::new(loc("Open editor")))
        .on_hover_text(if cfg!(target_os = "linux") {
            "Allow this plug-in to access your X11 display for this editor session."
        } else {
            "Open the plug-in's own editor."
        })
        .clicked()
}

fn supports_native_editor(plugin: PluginId) -> bool {
    cfg!(target_os = "macos") || plugin.binary_format().is_some()
}

pub(super) fn supported(card: Card<'_>) -> bool {
    plugin_id(card).is_some()
}

pub(super) fn plugin_id(card: Card<'_>) -> Option<PluginId> {
    let plugin: PluginId = card.value["pluginId"].as_str()?.parse().ok()?;
    if !cfg!(target_os = "macos")
        && matches!(
            plugin.binary_format(),
            None | Some(ndms_plugins::BinaryFormat::Au)
        )
    {
        return None;
    }
    if !plugin.supports_role(card.stage == DeviceKind::Instrument) {
        return None;
    }
    match card.stage {
        DeviceKind::Audio if card.value["builtinKind"].as_i64() == Some(-1) => Some(plugin),
        DeviceKind::Instrument
            if card.value["kind"].as_i64() == Some(-1) && plugin.binary_format().is_some() =>
        {
            Some(plugin)
        }
        _ => None,
    }
}

impl Target {
    fn midi_device(&self) -> hosted::Device {
        hosted::Device {
            generation: self.generation,
            track: self.track,
            id: self.device,
            plugin: self.plugin,
        }
    }

    fn from_card(
        session: &ProjectSession,
        track: TrackId,
        card: Card<'_>,
        plugin: PluginId,
        binary: Option<ApprovedBinary>,
    ) -> Result<Self, String> {
        Ok(Self {
            track,
            device: card.id,
            generation: session.stamp().generation,
            saved: SavedState::Insert(state_reference(card.value)?),
            plugin,
            binary,
        })
    }

    fn matches(
        &self,
        session: &ProjectSession,
        binaries: &BinaryInspector,
        rack_approved: &HashMap<DeviceId, Option<ApprovedBinary>>,
    ) -> bool {
        if session.stamp().generation != self.generation
            || !same_binary(self.binary.as_ref(), binaries.approved(self.plugin))
            || (self.binary.is_none() && self.plugin != APPROVED)
        {
            return false;
        }
        if let SavedState::Rack { .. } = self.saved
            && !rack_approved
                .get(&self.device)
                .is_some_and(|binary| same_binary(self.binary.as_ref(), binary.as_ref()))
        {
            return false;
        }
        self.current_state(session)
            .is_some_and(|state| state == self.saved)
    }

    fn current_state(&self, session: &ProjectSession) -> Option<SavedState> {
        match self.saved {
            SavedState::Insert(_) => {
                let (_, value) =
                    super::parameter_device(session, self.track, self.device, self.plugin)?;
                Some(SavedState::Insert(state_reference(value).ok()?))
            }
            SavedState::Rack { rack, .. } => {
                let leaf = session.hosted_rack_child(self.track, rack, self.device, self.plugin)?;
                Some(SavedState::Rack {
                    rack,
                    bytes: leaf.state,
                })
            }
        }
    }

    fn state_edit(
        &self,
        bytes: Vec<u8>,
        changed: Vec<u32>,
        picture: Option<Vec<u8>>,
    ) -> DeviceEditorEdit {
        let command = match &self.saved {
            SavedState::Insert(reference) => Command::SetHostedPluginState {
                device: self.device,
                expected_state: reference.clone(),
                bytes,
            },
            SavedState::Rack {
                rack,
                bytes: expected_state,
            } => Command::EditRack {
                rack: *rack,
                edit: RackEdit::SetHostedEffectState {
                    device: self.device,
                    plugin_id: self.plugin,
                    expected_state: expected_state.clone(),
                    bytes,
                },
            },
        };
        let mut commands = vec![command];
        if matches!(self.saved, SavedState::Insert(_))
            && let Some(bytes) = picture
        {
            commands.push(Command::SetHostedPluginPreview {
                device: self.device,
                plugin: self.plugin,
                bytes,
            });
        }
        DeviceEditorEdit::HostedState {
            commands,
            plugin: self.plugin,
            changed,
        }
    }

    fn initial_state(&self, doc: &ProjectDocument) -> Result<Option<PluginState>, String> {
        match &self.saved {
            SavedState::Insert(reference) => reference
                .as_deref()
                .map(|reference| read_hosted_state(doc, self.plugin, reference))
                .transpose(),
            SavedState::Rack { bytes, .. } if bytes.is_empty() => Ok(None),
            SavedState::Rack { bytes, .. } => PluginState::from_bytes(self.plugin, bytes.to_vec())
                .map(Some)
                .map_err(|error| error.to_string()),
        }
    }
}

fn state_reference(value: &serde_json::Value) -> Result<Option<String>, String> {
    match &value["state"] {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(reference) if reference.starts_with("plugin-states/") => {
            Ok(Some(reference.clone()))
        }
        _ => Err("Invalid saved plug-in state reference.".into()),
    }
}

#[cfg(target_os = "macos")]
fn scan_plugins() -> Result<Receiver<Result<Vec<PluginDescriptor>, String>>, String> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("ndms-plugin-scan-ui".into())
        .spawn(move || {
            let found = worker("ndms-plugin-scan").and_then(|path| {
                ndms_plugins::scan(&path, WORKER_TIMEOUT).map_err(|error| error.to_string())
            });
            let _ = sender.send(found);
        })
        .map_err(|error| error.to_string())?;
    Ok(receiver)
}

fn start_editor(
    ctx: &Context,
    session: &ProjectSession,
    target: Target,
    native_first: bool,
    capture: bool,
) -> Result<ActiveEditor, String> {
    let parameters = automation_parameters(session, &target);
    let doc = session.document().clone();
    let launch = target.clone();
    let (request, commands) = mpsc::sync_channel(1);
    let card = ParameterCard::default();
    if capture {
        card.picture_consent.store(1, Ordering::Release);
    }
    let requests = EditorRequests {
        commands,
        picture_consent: card.picture_consent.clone(),
    };
    let (event, events) = mpsc::sync_channel(16);
    let cancellation = Arc::new(OpenCancellation::default());
    let prepare = cancellation.clone();
    let wake = ctx.clone();
    std::thread::Builder::new()
        .name("ndms-plugin-editor-ui".into())
        .spawn(move || {
            if let Err(error) = run_editor(
                &doc,
                &launch,
                native_first,
                &parameters,
                requests,
                &event,
                (&prepare, &wake),
            ) {
                let _ = event.send(HostEvent::Failed(error));
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(ActiveEditor {
        target,
        request,
        events,
        phase: Phase::Opening,
        preparation: Some(Preparation {
            native: native_first,
            deadline: Instant::now() + LOAD_WAIT,
            cancellation: Some(cancellation),
        }),
        capture: None,
        snapshot: None,
        mcp: None,
        parameters: card,
        claims: Vec::new(),
        claim_version: 0,
        keys: Vec::new(),
        follow: follow::Follow::default(),
    })
}

fn automation_parameters(session: &ProjectSession, target: &Target) -> Vec<u32> {
    let manifest = session.document().manifest();
    let owner = if target.track == TrackId::MASTER {
        &manifest["master"]
    } else if let Some(track) = session.track_index(target.track) {
        &manifest["tracks"][track]
    } else {
        return Vec::new();
    };
    let lanes = crate::song::array(&owner["automation"]).iter();
    let parameters = match target.saved {
        SavedState::Insert(_) => {
            let Some((slot, _)) =
                super::parameter_device(session, target.track, target.device, target.plugin)
            else {
                return Vec::new();
            };
            let slot = slot.map_or(-1, |slot| slot as i64);
            lanes
                .filter_map(|lane| {
                    (lane["target"] == 3
                        && lane["deviceIndex"].as_i64().unwrap_or(-1) == slot
                        && lane["chain"].is_null()
                        && lane["slot"].is_null()
                        && !crate::song::array(&lane["points"]).is_empty())
                    .then_some(())?;
                    target
                        .plugin
                        .automation_parameter_number(lane["pluginParamId"].as_str()?)
                })
                .collect::<std::collections::BTreeSet<_>>()
        }
        SavedState::Rack { rack, .. } => {
            let Some(leaf) =
                session.hosted_rack_child(target.track, rack, target.device, target.plugin)
            else {
                return Vec::new();
            };
            lanes
                .filter_map(|lane| leaf.active_automation_parameter(lane, target.plugin))
                .collect()
        }
    };
    parameters
        .into_iter()
        .take(ndms_plugins::wire::MAX_EVENTS)
        .collect()
}

fn editor_worker() -> Result<std::path::PathBuf, String> {
    #[cfg(all(test, target_os = "linux"))]
    if let Some(path) = std::env::var_os("NDMS_TEST_PLUGIN_HOST") {
        return Ok(path.into());
    }
    worker("ndms-plugin-host")
}

fn run_editor(
    doc: &ProjectDocument,
    target: &Target,
    native_first: bool,
    automated_parameters: &[u32],
    EditorRequests {
        commands,
        picture_consent,
    }: EditorRequests,
    event: &SyncSender<HostEvent>,
    (cancellation, ctx): (&OpenCancellation, &Context),
) -> Result<(), String> {
    let plugin = target.plugin;
    let binary = target.binary.as_ref();
    let initial = target.initial_state(doc)?;
    if open_cancelled(&commands) {
        let _ = event.send(HostEvent::Closed);
        return Ok(());
    }
    let worker = editor_worker()?;
    let mut host = match binary {
        Some(binary) if native_first => PluginHost::open_editor_cancellable(
            &worker,
            plugin,
            binary,
            48_000,
            PREPARATION_WATCHDOG,
            cancellation,
        ),
        None if plugin != APPROVED => {
            return Err("Select and approve the plug-in binary before opening its editor.".into());
        }
        _ => PluginHost::open_cancellable(
            &worker,
            plugin,
            binary,
            48_000,
            PREPARATION_WATCHDOG,
            cancellation,
        ),
    }
    .map_err(|error| error.to_string())?;
    host.set_request_timeout(WORKER_TIMEOUT)
        .map_err(|error| error.to_string())?;
    // Undo can lead back to a device without saved settings.
    let first = host.save_state().ok();
    if let Some(state) = &initial {
        host.restore_state(state)
            .map_err(|error| error.to_string())?;
    }
    if open_cancelled(&commands) {
        host.close().map_err(|error| error.to_string())?;
        let _ = event.send(HostEvent::Closed);
        return Ok(());
    }
    let automated = |host: &mut PluginHost| {
        automated_parameters
            .iter()
            .filter_map(|&id| Some((id, host.parameter(id).ok()?)))
            .collect::<Vec<_>>()
    };
    let mut before = automated(&mut host);
    let mut initial_snapshot = initial.map(|state| Snapshot {
        picture: None,
        state,
        values: before.clone(),
    });
    let mut open = false;
    if event
        .send(HostEvent::Info {
            info: host.info().clone(),
            parameter_only: !native_first,
        })
        .is_err()
    {
        return host.close().map_err(|error| error.to_string());
    }
    let mut consent_epoch = picture_consent.load(Ordering::Acquire);
    if native_first {
        if open_cancelled(&commands) {
            host.close().map_err(|error| error.to_string())?;
            let _ = event.send(HostEvent::Closed);
            return Ok(());
        }
        // X11 needs the isolated backing store before the first window is mapped.
        if consent_epoch % 2 != 0 {
            host.set_editor_preview_capture(true)
                .map_err(|error| error.to_string())?;
        }
        let initial_event = match host.open_editor() {
            Ok(_) => {
                open = true;
                HostEvent::Window { open }
            }
            Err(PluginError::Rejected(_)) => HostEvent::EditorUnavailable,
            Err(error) => return Err(error.to_string()),
        };
        if event.send(initial_event).is_err() {
            return host.close().map_err(|error| error.to_string());
        }
    }
    let mut picture = None;
    let (mut claimed, mut version) = (Vec::new(), 0);
    let mut loads = 0;
    let mut serviced = Instant::now();
    let mut learn = None;
    loop {
        let interval = if !open {
            POLL
        } else if claimed.is_empty() {
            WINDOW_POLL
        } else {
            Duration::from_millis(12)
        };
        let message = commands.recv_timeout(if open {
            interval.saturating_sub(serviced.elapsed())
        } else {
            interval
        });
        let next = picture_consent.load(Ordering::Acquire);
        let remember = next % 2 != 0;
        if next != consent_epoch {
            picture = None;
            consent_epoch = next;
            host.set_editor_preview_capture(remember)
                .map_err(|error| error.to_string())?;
        }
        match message {
            Ok(HostCommand::Claims(next, tokens)) => {
                version = next;
                claimed = tokens;
            }
            Ok(HostCommand::Learn) => learn = Some(lane_learn::Listener::start(&mut host)?),
            Ok(HostCommand::Reopen) => {
                if remember {
                    host.set_editor_preview_capture(true)
                        .map_err(|error| error.to_string())?;
                }
                let status = match host.open_editor() {
                    Ok(_) => {
                        open = true;
                        HostEvent::Window { open }
                    }
                    Err(PluginError::Rejected(_)) => HostEvent::EditorUnavailable,
                    Err(error) => return Err(error.to_string()),
                };
                if event.send(status).is_err() {
                    break;
                }
            }
            Ok(HostCommand::CloseWindow) => {
                host.close_editor().map_err(|error| error.to_string())?;
                if remember {
                    take_card_picture(&mut host, event, &mut picture);
                }
                open = false;
                if !send_moves(&mut host, loads, event, ctx)?
                    || event.send(HostEvent::Window { open }).is_err()
                {
                    break;
                }
                ctx.request_repaint();
            }
            Ok(HostCommand::ReadParameters(ids)) => {
                if !send_parameters(&mut host, ids, event)? {
                    break;
                }
            }
            Ok(HostCommand::SetMidiParameters(values)) => {
                for (&id, &value) in &values {
                    host.set_parameter(id, value)
                        .map_err(|error| error.to_string())?;
                }
                if !send_parameters(&mut host, values.into_keys(), event)? {
                    break;
                }
            }
            Ok(HostCommand::Restore(load, state)) => {
                let state = (state.as_ref().or(first.as_ref()))
                    .ok_or("The plug-in did not provide its first settings.")?;
                host.restore_state(state)
                    .map_err(|error| error.to_string())?;
                loads = load;
                before = automated(&mut host);
                initial_snapshot = Some(Snapshot {
                    picture: None,
                    state: state.clone(),
                    values: before.clone(),
                });
            }
            Ok(HostCommand::ReadPreset(reply)) => {
                let _ = reply.send(host.save_state().map_err(|error| error.to_string()));
            }
            Ok(HostCommand::Capture(applied, reply)) => {
                // Changes that the window has not reported yet belong to these settings.
                if open && !send_moves(&mut host, loads, event, ctx)? {
                    break;
                }
                let captured = host.save_state().map(|state| {
                    let saved = (applied.as_ref().or(initial_snapshot.as_ref()))
                        .map(|snapshot| &snapshot.state)
                        .or(first.as_ref());
                    follow::Captured {
                        changed: saved.is_none_or(|saved| saved.as_bytes() != state.as_bytes()),
                        snapshot: Snapshot {
                            state,
                            values: automated(&mut host),
                            picture: picture.take(),
                        },
                    }
                });
                let _ = reply.send(captured.map_err(|error| error.to_string()));
            }
            Ok(HostCommand::Snapshot(applied, reply)) => {
                let _ = reply.send(Snapshot::read(
                    &mut host,
                    applied.as_ref().or(initial_snapshot.as_ref()),
                    &before,
                    picture.take(),
                ));
            }
            Ok(HostCommand::Close) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        // A busy command queue must not keep the window from being read.
        if open && serviced.elapsed() >= interval {
            serviced = Instant::now();
            let (window, keys) = host
                .service_editor(&claimed)
                .map_err(|error| error.to_string())?;
            open = window.is_some();
            if !keys.is_empty() && event.send(HostEvent::Keys(version, keys)).is_err() {
                break;
            }
            if !open && remember {
                take_card_picture(&mut host, event, &mut picture);
            }
            if !send_moves(&mut host, loads, event, ctx)? {
                break;
            }
            if let Some(id) = lane_learn::Listener::hear(&mut learn, &mut host)?
                && (!send_parameters(&mut host, [id], event)?
                    || event.send(HostEvent::Touched(id)).is_err())
            {
                break;
            }
            if !open {
                if event.send(HostEvent::Window { open }).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        }
    }
    host.close().map_err(|error| error.to_string())?;
    let _ = event.send(HostEvent::Closed);
    Ok(())
}

fn take_card_picture(
    host: &mut PluginHost,
    events: &SyncSender<HostEvent>,
    pending: &mut Option<Vec<u8>>,
) {
    let bytes = host
        .take_editor_preview()
        .ok()
        .flatten()
        .filter(|bytes| picture::valid_capture(bytes));
    if let Some(bytes) = bytes {
        *pending = Some(bytes);
    } else {
        let _ = events.try_send(HostEvent::PictureUnavailable);
    }
}

/// Report what the window changed. Returns false when the desktop stopped listening.
fn send_moves(
    host: &mut PluginHost,
    loads: u64,
    event: &SyncSender<HostEvent>,
    ctx: &Context,
) -> Result<bool, String> {
    let moves = host
        .take_editor_moves()
        .map_err(|error| error.to_string())?;
    if moves == ndms_plugins::EditorMoves::default() {
        return Ok(true);
    }
    let sent = event.send(HostEvent::Moved(loads, moves)).is_ok();
    ctx.request_repaint();
    Ok(sent)
}

fn send_parameters(
    host: &mut PluginHost,
    ids: impl IntoIterator<Item = u32>,
    event: &SyncSender<HostEvent>,
) -> Result<bool, String> {
    let mut values = Vec::new();
    for id in ids {
        let value = match host.parameter(id) {
            Ok(value) => value,
            Err(PluginError::Rejected(_)) => {
                values.push((id, None));
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        let text = match host.parameter_text(id) {
            Ok(text) if !text.trim().is_empty() => Some(text),
            Ok(_) | Err(PluginError::Rejected(_)) => None,
            Err(error) => return Err(error.to_string()),
        };
        values.push((id, Some(ParameterReading { value, text })));
    }
    Ok(event.send(HostEvent::Parameters(values)).is_ok())
}

fn open_cancelled(commands: &Receiver<HostCommand>) -> bool {
    matches!(
        commands.try_recv(),
        Ok(HostCommand::Close) | Err(TryRecvError::Disconnected)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn mixer_editor_request_uses_the_existing_device_approval() {
        let mut session = ProjectSession::new(crate::project_template::new());
        let track = session.track_id(1).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::InsertHostedPlugin {
                    track,
                    index: 0,
                    plugin_id: APPROVED,
                }],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let (_, value) = session.hosted_device(track, device, APPROVED).unwrap();
        let card = Card {
            id: device,
            stage: DeviceKind::Audio,
            slot: 0,
            value,
        };
        let mut plugins = PluginInspector::default();
        plugins.open_from_mixer(&session, track, card);
        assert!(plugins.pending_open.is_none());
        assert!(plugins.take_approval().is_none());

        plugins.confirm_processing(&HostedApproval {
            stamp: session.stamp(),
            track,
            device,
            plugin_id: APPROVED,
            binary: None,
        });
        plugins.open_from_mixer(&session, track, card);
        let (target, native) = plugins.pending_open.take().unwrap();
        assert!(native);
        assert_eq!(target.device, device);
        assert!(target.matches(&session, &plugins.binaries, &plugins.rack_approved));
    }

    #[test]
    fn cancelled_open_does_not_need_a_worker() {
        let (sender, receiver) = mpsc::sync_channel(1);
        assert!(!open_cancelled(&receiver));
        sender.send(HostCommand::Close).unwrap();
        assert!(open_cancelled(&receiver));
        drop(sender);
        assert!(open_cancelled(&receiver));
    }
}
