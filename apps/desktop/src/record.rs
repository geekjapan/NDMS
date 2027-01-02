// SPDX-License-Identifier: AGPL-3.0-only

mod arming;
pub(crate) mod automation_loop;
mod capture;
mod default_input;
mod edits;
pub(crate) mod input_setup;
pub(crate) mod live_audio;
pub(crate) mod live_midi;
mod lost_input;
mod mcp;
mod monitor;
pub(crate) use mcp::{ScriptRecorderRequest, ScriptRecorderSnapshot};
mod retry;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub(crate) use capture::host_time;
pub(crate) use capture::{hardware_channels, midi_source_uid};
pub(crate) mod parameters;
mod previous;
mod slot;
#[cfg(test)]
pub(crate) mod stepped;
pub(crate) mod tempo;
pub(crate) use slot::{RemoteSlotTake, elapsed};

#[derive(Clone, Copy)]
pub(crate) struct SessionClipPreview {
    pub(crate) track: TrackId,
    pub(crate) scene: usize,
    pub(crate) span: ndms_recording::SessionSpan,
}

use crate::settings::loc;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use eframe::egui::{self, Context, RichText, Ui};
use ndms_io::AudioDeviceInfo;
use ndms_project::ProjectDocument;
use ndms_recording::{Recording, RecordingError};
use ndms_session::{Command, ProjectSession, Stamp, TrackId};
use ndms_transport::TempoMap;

use self::capture::{AudioSource, Capture, CaptureReport, Settings};
use self::input_setup::{InputLayout, physical_label};
use crate::playback::{AsioInput, GraphReadiness, Playback};
use crate::settings::input_setup::InputSetup;
use crate::settings::{Language, Preferences, Settings as AppSettings, Shortcut};
use crate::theme::{primary_button, quiet_button, role, secondary, strong};
use crate::{Action, Desktop, Workspace, files};

#[cfg(test)]
mod arrangement_tests;
#[cfg(test)]
mod count_in_tempo_tests;
#[cfg(test)]
mod live_edit_tests;
#[cfg(test)]
mod live_tempo_tests;
#[cfg(test)]
mod loop_mode_tests;
#[cfg(test)]
mod loop_tempo_tests;
#[cfg(test)]
mod punch_tempo_tests;
#[cfg(test)]
mod retry_shortcut_tests;
#[cfg(test)]
mod slot_tempo_tests;
#[cfg(test)]
mod tapped_tempo_tests;
#[cfg(test)]
mod tempo_drag_tests;
#[cfg(test)]
pub(crate) mod tempo_follow_tests;
#[cfg(test)]
mod transport_tests;

/// A take's laps and punch points are fixed in samples when it starts.
const LOOP_REGION: [&str; 3] = ["loopOn", "loopStart", "loopEnd"];
const RECORDING_STOP_GRACE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(crate) struct RecordingState {
    open: bool,
    devices: Option<Vec<AudioDeviceInfo>>,
    pending_input: Option<String>,
    default_input: default_input::DefaultInput,
    settings: Settings,
    monitor: monitor::Monitoring,
    phase: Phase,
    loop_preview: live_midi::LoopPreview,
    pending_arms: Option<arming::PendingArms>,
    tapped_tempo: Option<tempo::TappedTempo>,
    message: Option<String>,
    recovery_root: Option<PathBuf>,
    active_slot: Option<slot::Active>,
    joined_slots: Vec<slot::Joined>,
    joining_slot: Option<slot::Authorization>,
    permission_attempt: u64,
    slot_take_start: Option<Stamp>,
    previous_slot_landing: Option<Stamp>,
    slot_landings: Vec<slot::Landing>,
    mcp_authorization: Option<mcp::Authorization>,
    mcp_slots: Vec<TrackId>,
    mcp_stops: Vec<mcp::TakeStop>,
    retry: Option<retry::Retry>,
    retired_slot_takes: Vec<retry::RetiredSlotTake>,
    previous_take: Option<previous::PreviousTake>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Preparing(Stamp, Intent),
    Authorizing(mpsc::Receiver<Result<(), ndms_io::IoError>>, Stamp, Intent),
    Capturing(Box<Capture>),
    Finishing(mpsc::Receiver<Finished>, PathBuf),
    Review(Box<Review>),
    Saving(mpsc::Receiver<Saved>, PathBuf),
}

struct Origin {
    stamp: Stamp,
    document: ProjectDocument,
    manual_bpm: Option<f64>,
    parameter_snapshot: ndms_session::CommandSnapshot,
    parameters: std::collections::BTreeMap<usize, Vec<parameters::Write>>,
    tempo: Option<TempoMap>,
    /// The tracks by the take's own indices: the order it started with, then later additions.
    tracks: Vec<TrackId>,
    /// Where those tracks are now, once the project was edited during the take.
    landing: Option<Vec<Option<usize>>>,
}

impl Origin {
    fn from_session(session: &ndms_session::ProjectSession) -> Self {
        Self {
            stamp: session.stamp(),
            document: session.document().clone(),
            manual_bpm: session.manual_tempo_bpm(),
            parameter_snapshot: session.command_snapshot(),
            parameters: Default::default(),
            tempo: session.playback_tempo().ok(),
            tracks: crate::playback::track_order(session),
            landing: None,
        }
    }

    /// Whether an edit after this origin leaves the take's clock and loop region alone.
    fn same_clock(&self, session: &ProjectSession) -> bool {
        let before = &self.document.manifest()["transport"];
        let after = &session.document().manifest()["transport"];
        self.stamp.generation == session.stamp().generation
            && self.tempo == session.playback_tempo().ok()
            && LOOP_REGION.iter().all(|&key| before[key] == after[key])
    }

    /// Land the same take on an edited project.
    fn follow(&mut self, session: &ProjectSession) {
        let next = Self::from_session(session);
        for track in next.tracks {
            if !self.tracks.contains(&track) {
                self.tracks.push(track);
            }
        }
        let landing = self.tracks.iter().map(|&track| session.track_index(track));
        *self = Self {
            parameters: std::mem::take(&mut self.parameters),
            landing: Some(landing.collect()),
            tracks: std::mem::take(&mut self.tracks),
            ..next
        };
    }

    /// The take's index of every track in the project's order.
    fn take_order(&self, session: &ProjectSession) -> Vec<usize> {
        crate::playback::track_order(session)
            .into_iter()
            .map(|track| {
                self.tracks
                    .iter()
                    .position(|&own| own == track)
                    .expect("a take track")
            })
            .collect()
    }

    fn prepare(
        &self,
        recording: &Recording,
    ) -> Result<(ProjectDocument, ndms_session::RecordedPass), RecordingError> {
        let writes = recording
            .selected_take()
            .and_then(|index| self.landing_parameters().remove(&index));
        if let Some(writes) = writes {
            let (parameters, _) = self
                .parameter_snapshot
                .prepare_recorded_parameters(&writes)?;
            recording.prepare_with_parameters(&parameters)
        } else {
            let snapshot = ProjectSession::new(self.document.clone());
            recording.prepare_for_adoption(&snapshot, snapshot.stamp())
        }
    }

    /// The recorded automation of each pass, without the controls that were deleted since.
    fn landing_parameters(&self) -> std::collections::BTreeMap<usize, Vec<parameters::Write>> {
        let mut passes = self.parameters.clone();
        if self.landing.is_some() {
            passes.retain(|_, writes| {
                writes.retain(|(command, _)| self.parameter_snapshot.records_parameter(command));
                !writes.is_empty()
            });
        }
        passes
    }

    fn place_tracks(&self, recording: &mut Recording) {
        if let Some(landing) = &self.landing {
            recording.follow_tracks(landing.clone());
        }
    }

    /// What the project calls one of the take's tracks now.
    fn track_title(&self, track: usize) -> String {
        let index = match &self.landing {
            Some(landing) => landing[track],
            None => Some(track),
        };
        match index {
            Some(index) => {
                crate::song::track_title(&self.document.manifest()["tracks"][index], index)
            }
            None => "a deleted track".into(),
        }
    }

    fn prepare_edit(&self, recording: &Recording) -> Result<PreparedTake, RecordingError> {
        let (document, pass) = self.prepare(recording)?;
        let preview =
            self.parameter_snapshot
                .preview_recording(&document, &pass, recording.directory())?;
        Ok((preview, pass))
    }
}

type PreparedTake = (ndms_session::EditPreview, ndms_session::RecordedPass);

struct Review {
    origin: Origin,
    recording: Recording,
    report: CaptureReport,
    applied: Option<Stamp>,
}

impl Review {
    fn save_to(
        &self,
        destination: &Path,
        record_version: bool,
    ) -> Result<(ProjectDocument, ndms_session::RecordedPass), String> {
        let (project, pass) = self
            .origin
            .prepare(&self.recording)
            .map_err(|error| error.to_string())?;
        Ok((
            crate::files::save_copy(&project, destination, record_version)?,
            pass,
        ))
    }
}

struct Finished {
    prepared: Option<Result<PreparedTake, RecordingError>>,
    origin: Origin,
    recording: Result<Recording, RecordingError>,
    report: CaptureReport,
}

impl Finished {
    /// True when the performer gave no input, not when input was lost on the way.
    fn captured_nothing(&self) -> bool {
        matches!(self.prepared, Some(Err(RecordingError::Empty)))
            || self
                .recording
                .as_ref()
                .is_ok_and(|take| take.takes().is_empty() && self.report.lossless(take))
    }
}

struct Saved {
    review: Box<Review>,
    document: Result<(ProjectDocument, ndms_session::RecordedPass), String>,
}

#[derive(Clone, Copy)]
enum Intent {
    Existing,
    Rolling,
    Slot { track: TrackId, scene: usize },
}

pub(crate) enum RecordingAction {
    ShowSession,
    RecordSlot { track: TrackId, scene: usize },
    Refresh,
    OpenMidiSettings,
    SetMonitoring(bool),
    Start,
    Stop,
    StopSlot(TrackId),
    Toggle,
    ResumeAutomation,
    RetryTake,
    SetLoopMode { replace: bool },
    SelectTake(usize),
    DiscardLatest,
    Save,
    KeepJournal,
    DeletePreviousTake,
}

impl RecordingState {
    pub(crate) fn sync_asio_input(&mut self, active: Option<AsioInput<'_>>) {
        self.default_input.keep_running_driver(active);
        if self.settings.audio_device.as_deref().is_some_and(|id| {
            id.starts_with("asio:") && active.is_none_or(|active| active.config.device_id != id)
        }) {
            self.pending_input = self
                .settings
                .audio_device
                .take()
                .map(|id| InputSetup::key(&id).to_owned());
            return;
        }
        if self.settings.audio_device.is_none()
            && let Some(input) = active
            && self.pending_input.as_deref() == Some(InputSetup::key(&input.config.device_id))
        {
            self.settings.audio_device = Some(input.config.device_id.clone());
            self.pending_input = None;
        }
    }

    pub(crate) fn with_recovery_root(root: Option<&Path>) -> Self {
        Self {
            recovery_root: root.map(|root| root.join(crate::settings::storage::RECORDINGS)),
            ..Self::default()
        }
    }

    /// An armed gamepad input starts a MIDI take without a hardware port.
    #[cfg(test)]
    pub(crate) fn with_test_gamepad(root: &Path) -> Self {
        let mut state = Self::with_recovery_root(Some(root));
        state.settings.gamepad = true;
        state
    }

    pub(crate) fn reveal(&mut self) {
        self.open = true;
    }

    pub(crate) fn gamepad_take(&self) -> Option<(&Path, u64)> {
        let primary = match &self.phase {
            Phase::Capturing(capture) => Some(capture.as_ref()),
            _ => None,
        };
        primary
            .into_iter()
            .chain(self.joined_slots.iter().filter_map(slot::Joined::capture))
            .find_map(|capture| {
                capture
                    .gamepad_start()
                    .map(|start| (capture.directory(), start))
            })
    }

    fn captures_mut(&mut self) -> impl Iterator<Item = &mut Capture> {
        let primary = match &mut self.phase {
            Phase::Capturing(capture) => Some(capture.as_mut()),
            _ => None,
        };
        primary.into_iter().chain(
            self.joined_slots
                .iter_mut()
                .filter_map(slot::Joined::capture_mut),
        )
    }

    /// Start new takes with the computer keys that stay down.
    pub(crate) fn hold_keyboard(&mut self, presses: &[crate::held_input::Press]) {
        for capture in self.captures_mut() {
            capture.hold_keyboard(presses);
        }
    }

    pub(crate) fn record_virtual_midi(
        &mut self,
        host_time: u64,
        input: crate::held_input::Input,
        event: ndms_midi::MidiEvent,
    ) {
        for capture in self.captures_mut() {
            capture.virtual_midi(host_time, input, event);
        }
    }

    pub(crate) fn receive_routed_midi(&mut self, batch: &crate::playback::routed_midi::Batch) {
        for capture in self.captures_mut() {
            capture.routed_midi(batch);
        }
    }

    pub(crate) fn record_gamepad_notes(
        &mut self,
        sampled_at: u64,
        notes: Vec<(u64, ndms_midi::MidiEventKind)>,
        overrun: bool,
    ) {
        for capture in self.captures_mut() {
            capture.gamepad_notes(sampled_at, &notes, overrun);
        }
    }

    fn input_settings(&self, preferences: &Preferences) -> Settings {
        Settings {
            audio_device: self.audio_device().map(str::to_owned),
            input_port: self.monitor.port(),
            // Headless recording tests can feed synthetic notes without a platform gamepad driver.
            gamepad: preferences.gamepad_input_enabled() || (cfg!(test) && self.settings.gamepad),
            disabled_inputs: self
                .audio_device()
                .and_then(|device| preferences.audio_input_setups.get(InputSetup::key(device)))
                .map(|setup| setup.disabled.clone())
                .unwrap_or_default(),
            midi_ports: preferences.approved_midi_ports().collect(),
            midi_mpe: preferences.midi_mpe,
            ..self.settings.clone()
        }
    }

    pub(crate) fn mcp_audio_inputs(
        &self,
        playback: &Playback,
        preferences: &Preferences,
    ) -> Option<(&str, Vec<Option<String>>)> {
        let selected = self.settings.audio_device.as_deref()?;
        let layout = self.input_layout(playback.asio_input(), preferences)?;
        if !(1..=64).contains(&layout.channels) {
            return None;
        }
        let channels = (0..layout.channels)
            .map(|first| {
                layout.allows(first, 1).then(|| {
                    layout
                        .setup
                        .and_then(|setup| setup.name(first, 1))
                        .or_else(|| layout.names.get(usize::from(first)).map(String::as_str))
                        .unwrap_or_default()
                        .to_owned()
                })
            })
            .collect();
        Some((selected, channels))
    }

    pub(crate) fn count_in_bars(&self) -> u8 {
        self.settings.count_in_bars
    }

    pub(crate) fn restore_count_in(&mut self, preferences: &Preferences) {
        self.settings.count_in_bars = preferences.count_in_bars;
    }

    /// End the open capture and leave its take waiting for review.
    #[cfg(test)]
    pub(crate) fn test_take_awaiting_review(&mut self) {
        let Phase::Capturing(capture) = std::mem::take(&mut self.phase) else {
            panic!("no open capture");
        };
        let finished = capture.stop_streams().finish();
        self.phase = Phase::Review(Box::new(Review {
            origin: finished.origin,
            recording: finished.recording.unwrap(),
            report: finished.report,
            applied: None,
        }));
    }

    #[cfg(test)]
    pub(crate) fn test_prevent_auto_apply(&mut self) {
        let Phase::Capturing(capture) = &mut self.phase else {
            panic!("no open capture");
        };
        capture.test_prevent_auto_apply();
    }

    #[cfg(test)]
    pub(crate) fn set_test_count_in(&mut self, bars: u8) {
        self.settings.count_in_bars = bars;
    }

    pub(crate) fn show_count_in(&mut self, ui: &mut Ui, language: Language) {
        ui.horizontal_wrapped(|ui| {
            ui.label(language.text("Count-in"));
            for (bars, label) in [(0, "Off"), (1, "1 bar"), (2, "2 bars"), (4, "4 bars")] {
                let label = language.text(label);
                let bars_now = &mut self.settings.count_in_bars;
                let response = ui.selectable_value(bars_now, bars, label);
                let selected = *bars_now == bars;
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::RadioButton,
                        response.enabled(),
                        selected,
                        label,
                    )
                });
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn test_pending_slot(
        &mut self,
        stamp: Stamp,
        track: TrackId,
        scene: usize,
    ) -> mpsc::Sender<Result<(), ndms_io::IoError>> {
        let (send, receive) = mpsc::channel();
        self.permission_attempt = self.permission_attempt.wrapping_add(1);
        self.phase = Phase::Authorizing(receive, stamp, Intent::Slot { track, scene });
        send
    }

    #[cfg(test)]
    pub(crate) fn use_test_recording_input(&mut self, recovery: &Path) {
        self.recovery_root = Some(recovery.to_owned());
        self.settings.gamepad = true;
    }

    #[cfg(test)]
    pub(crate) fn set_test_audio_inputs(&mut self, selected: Option<&str>, layout: &[(&str, u16)]) {
        self.settings.audio_device = selected.map(str::to_owned);
        self.devices = Some(
            layout
                .iter()
                .map(|(id, channels)| AudioDeviceInfo {
                    id: (*id).to_owned(),
                    name: "Synthetic device name".into(),
                    is_default_output: false,
                    is_default_input: false,
                    input_channels: Some(*channels),
                    output_channels: None,
                    sample_rate: Some(48_000),
                    buffer_frames: None,
                })
                .collect(),
        );
    }

    /// Hold the transport with a take that has one finished note.
    #[cfg(test)]
    pub(crate) fn start_synthetic_take(
        &mut self,
        root: &std::path::Path,
        session: &ProjectSession,
    ) {
        use crate::record::live_midi::tests::event;
        let span = ndms_recording::RecordingSpan {
            start: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        };
        let (mut capture, mut input) =
            Capture::synthetic_midi_preview(root, session, span, &[0], true);
        let generation = session.stamp().generation;
        assert_eq!(input.push(generation, 1, &[event(0, false)]), 1);
        assert_eq!(input.push(generation, 6_000, &[event(0, true)]), 1);
        capture.preview_test_clock(24_000);
        self.phase = Phase::Capturing(Box::new(capture));
    }

    /// Save the finished take and return the project that holds it.
    #[cfg(test)]
    pub(crate) fn save_synthetic_take(&self, path: &std::path::Path) -> ProjectDocument {
        let Phase::Review(review) = &self.phase else {
            panic!("missing take: {:?}", self.message);
        };
        review.save_to(path, false).unwrap().0
    }

    pub(crate) fn busy(&self) -> bool {
        let pending = match &self.phase {
            Phase::Idle => false,
            Phase::Review(review) => review.applied.is_none(),
            _ => true,
        };
        pending || !self.joined_slots.is_empty() || self.joining_slot.is_some()
    }

    pub(crate) fn capturing(&self) -> bool {
        !self.joined_slots.is_empty()
            || matches!(
                self.phase,
                Phase::Preparing(..)
                    | Phase::Authorizing(..)
                    | Phase::Capturing(_)
                    | Phase::Finishing(..)
                    | Phase::Saving(..)
            )
    }

    /// Whether Record is about to start a take with the keys that are down now.
    pub(crate) fn preparing(&self) -> bool {
        matches!(self.phase, Phase::Preparing(..) | Phase::Authorizing(..))
    }

    pub(crate) fn accepts_live_input(&self) -> bool {
        matches!(&self.phase, Phase::Capturing(capture) if !capture.stopping())
            || self
                .joined_slots
                .iter()
                .filter_map(slot::Joined::capture)
                .any(|capture| !capture.stopping())
    }

    pub(crate) fn arrangement_captures_parameters(&self) -> bool {
        matches!(&self.phase, Phase::Capturing(capture) if capture.takes_parameters())
    }

    pub(crate) fn arrangement_parameter_position(&self) -> Option<(Stamp, f64)> {
        match &self.phase {
            Phase::Capturing(capture) => capture
                .parameter_position()
                .map(|position| (position.stamp, position.beat)),
            _ => None,
        }
    }

    pub(crate) fn arrangement_count_in_transport(&self) -> bool {
        matches!(&self.phase, Phase::Capturing(capture) if capture.owns_count_in_transport())
    }

    // Finishing and saving still block edits but no longer accept input.
    pub(crate) fn can_stop(&self) -> bool {
        matches!(self.phase, Phase::Preparing(..) | Phase::Authorizing(..))
            || matches!(&self.phase, Phase::Capturing(capture) if !capture.stopping())
            || self.joining_slot.is_some()
            || self.slot_indicator().is_some()
            || self.retry.as_ref().is_some_and(|retry| !retry.cancelled())
    }

    pub(crate) fn session_clips(&self, session: &ProjectSession) -> Vec<SessionClipPreview> {
        match &self.phase {
            Phase::Capturing(capture) => capture.session_clips(session),
            _ => Vec::new(),
        }
    }

    pub(crate) fn session_capture(&self) -> bool {
        matches!(&self.phase, Phase::Capturing(capture) if capture.is_session())
    }
}

impl RecordingState {
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        workspace: Option<&Workspace>,
        playback: &Playback,
        settings: &AppSettings,
        actions: &mut Vec<Action>,
    ) {
        let preferences = &settings.current;
        let live = self.can_stop();
        let caption = if live {
            "Stop recording"
        } else {
            "Recording…"
        };
        if ui
            .add_enabled(
                workspace.is_some() || self.busy(),
                if live {
                    primary_button(caption)
                } else {
                    quiet_button(caption)
                },
            )
            .clicked()
        {
            self.reveal();
            if live {
                actions.push(Action::Recording(RecordingAction::Stop));
            }
        }

        let tr = |label: &'static str| preferences.ui_language().text(label);
        let mode_label = |replace| tr(if replace { "Replace" } else { "Overdub" });
        let replace = self.loop_record_replace();
        let mode = ui
            .menu_button(mode_label(replace), |ui| {
                for option in [false, true] {
                    if ui
                        .selectable_label(option == replace, mode_label(option))
                        .clicked()
                    {
                        actions.push(Action::Recording(RecordingAction::SetLoopMode {
                            replace: option,
                        }));
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text(format!(
                "{} · {}",
                tr("MIDI loop recording mode"),
                preferences.label(ui.ctx(), Shortcut::LoopRecordMode)
            ));
        mode.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                format!(
                    "{} · {}",
                    tr("MIDI loop recording mode"),
                    mode_label(replace)
                ),
            )
        });
        self.show_window(ui.ctx(), workspace, playback, settings, actions);
    }

    pub(crate) fn show_window(
        &mut self,
        ctx: &egui::Context,
        workspace: Option<&Workspace>,
        playback: &Playback,
        settings: &AppSettings,
        actions: &mut Vec<Action>,
    ) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        // The project bar draws this window before the transport claims its rows.
        // Start below the previous frame's transport, respecting any user position.
        let position = egui::panel::PanelState::load(ctx, egui::Id::new("transport")).map_or_else(
            || ctx.content_rect().center(),
            |bar| bar.rect.left_bottom() + egui::vec2(16.0, 16.0),
        );
        egui::Window::new(loc("Recording"))
            .id(egui::Id::new("ndms recording"))
            .open(&mut open)
            .default_pos(position)
            .default_width(520.0)
            .max_width(560.0)
            .resizable(true)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(460.0)
                    .show(ui, |ui| {
                        self.draw_content(ui, workspace, playback, settings, actions);
                    });
            });
        self.open = open;
    }
}

/// An armed group records nothing (EngineRecording.cpp:65-73).
fn is_armed_input(track: &serde_json::Value) -> bool {
    track["armed"] == true && matches!(track["type"].as_u64().unwrap_or(0), 0 | 1)
}

enum RecordTarget {
    Current,
    Arm(TrackId),
    /// An audio track to arm although no input device is selected.
    ArmWithoutInput(TrackId),
    Automation,
}

impl RecordingState {
    fn arrangement_target(&self, workspace: &Workspace) -> RecordTarget {
        let session = &workspace.session;
        let tracks = crate::song::array(&session.document().manifest()["tracks"]);
        if tracks.iter().any(is_armed_input) {
            return RecordTarget::Current;
        }
        let recordable =
            |index: usize| matches!(tracks[index]["type"].as_u64().unwrap_or(0), 0 | 1);
        let selected = workspace
            .selected_track()
            .and_then(|id| session.track_index(id));
        let Some(index) = selected
            .filter(|&i| recordable(i))
            .or_else(|| (0..tracks.len()).rev().find(|&i| recordable(i)))
        else {
            return RecordTarget::Automation;
        };
        let Some(track) = session.track_id(index) else {
            return RecordTarget::Automation;
        };
        let row = &tracks[index];
        if row["type"] != 1
            && !self.may_have_input()
            && (row["recordInput"].is_null() || row["recordInput"] == 0)
        {
            RecordTarget::ArmWithoutInput(track)
        } else {
            RecordTarget::Arm(track)
        }
    }
}

/// Whether a launch could change what the song plays, or a physical input waits for the Session's
/// first sample. The empty slots of an audio track accept a take of their own, but they must not
/// defer control recording until the first Session snapshot.
fn session_can_play(manifest: &serde_json::Value) -> bool {
    use crate::song::array;
    array(&manifest["tracks"]).iter().any(|track| {
        track["type"].as_u64().unwrap_or(0) != 0
            || !array(&track["sessionSlots"]).is_empty()
            || track["armed"] == true && track["recordInput"].as_i64().unwrap_or(0) == 0
    }) || array(&manifest["session"]["scenes"])
        .iter()
        .any(|scene| !scene["tempo"].is_null() || !scene["sigNum"].is_null())
}

impl Desktop {
    pub(crate) fn record_button_active(&self) -> bool {
        self.tempo_recording.transport_armed || self.recording.can_stop()
    }

    /// Press the record button for a phone unless it already shows what the phone asks for.
    /// Returns why no take started.
    pub(crate) fn record_from_phone(&mut self, on: bool, ctx: &Context) -> Option<String> {
        if on == self.record_button_active() {
            return None;
        }
        self.dispatch(Action::Recording(RecordingAction::Toggle), ctx);
        (on && !self.record_button_active()).then(|| {
            let message = self.recording.message.clone();
            message.unwrap_or_else(|| "The recording could not start.".into())
        })
    }

    pub(crate) fn recording_action(&mut self, action: RecordingAction, ctx: &Context) {
        self.find_default_input_for(&action);
        let action = match action {
            RecordingAction::Toggle => {
                if self.tempo_recording.transport_armed {
                    self.finish_transport_automation(ctx);
                    return;
                }
                let target = (!self.recording.busy()).then(|| self.record_target());
                if let Some(RecordTarget::ArmWithoutInput(track)) = target {
                    self.arm_without_input(track, ctx);
                }
                // Record writes automation even when no take can start
                // (EngineRecordingMidi.cpp 403-407).
                if let Some(RecordTarget::Automation | RecordTarget::ArmWithoutInput(_)) = target {
                    self.tempo_recording.transport_armed = true;
                    ctx.request_repaint();
                    return;
                }
                self.recording.reveal();
                if self.recording.can_stop() {
                    RecordingAction::Stop
                } else if !self.recording.busy() {
                    RecordingAction::Start
                } else {
                    return;
                }
            }
            action => action,
        };
        match action {
            RecordingAction::ResumeAutomation
                if !self.recording.busy() && self.modal.is_none() && !self.settings.is_open() =>
            {
                self.tempo_recording.resume_independent();
                ctx.request_repaint();
            }
            RecordingAction::ShowSession => {
                self.recording.reveal();
                if !self.recording.busy() {
                    self.recording.settings.session_slots = true;
                }
            }
            RecordingAction::Refresh if !self.recording.busy() => {
                self.refresh_recording_devices(
                    ndms_io::enumerate_audio().map_err(|error| error.to_string()),
                    ndms_io::inventory().map_err(|error| error.to_string()),
                );
            }
            RecordingAction::OpenMidiSettings => self.settings.open_midi(),
            RecordingAction::SetMonitoring(enable) => {
                self.recording.message = self.set_monitoring(enable, ctx).err();
                ctx.request_repaint();
            }
            RecordingAction::RecordSlot { track, scene } => {
                self.recording.open = true;
                self.recording.message = self.authorize_slot(ctx, track, scene).err();
                ctx.request_repaint();
            }
            RecordingAction::Start if !self.recording.busy() => {
                self.recording.message = self.start_from_transport(ctx).err();
                ctx.request_repaint();
            }
            RecordingAction::StopSlot(track) => {
                self.end_slot_captures(Some(track), false);
                ctx.request_repaint();
            }
            RecordingAction::Stop => {
                if self.tempo_recording.write_armed() {
                    self.finish_transport_automation(ctx);
                }
                self.end_slot_captures(None, false);
                self.cancel_retry();
                if matches!(
                    self.recording.phase,
                    Phase::Preparing(..) | Phase::Authorizing(..)
                ) {
                    self.finish_mcp_authorization(Err(ndms_mcp::HostRequestError::Denied));
                    self.recording.phase = Phase::Idle;
                    self.recording.message = Some("Recording canceled.".into());
                }
                self.poll_session_capture();
                if let Phase::Capturing(capture) = &mut self.recording.phase {
                    capture.poll_arrangement_count_in(&mut self.playback);
                    capture.cancel_arrangement_count_in(&mut self.playback);
                }
                self.commit_arrangement_stop_tempo(ctx);
                if let Phase::Capturing(capture) = &mut self.recording.phase {
                    capture.request_stop();
                }
            }
            RecordingAction::SetLoopMode { replace } => {
                if let Err(error) = self.recording.set_loop_record_mode(replace) {
                    self.error("Could not switch MIDI loop recording mode", error);
                }
            }
            RecordingAction::RetryTake => {
                self.retry_take(None);
            }
            RecordingAction::SelectTake(index) => self.change_take(ctx, Some(index)),
            RecordingAction::DiscardLatest => self.change_take(ctx, None),
            RecordingAction::Save => self.save_recording(ctx),
            RecordingAction::DeletePreviousTake => self.recording.delete_previous_take(),
            RecordingAction::KeepJournal => {
                if let Phase::Review(review) = &self.recording.phase {
                    let mut message = format!(
                        "Recovery journal kept at {}",
                        review.recording.directory().display()
                    );
                    if let Some(note) = &review.report.parameter_recovery_note {
                        message.push(' ');
                        message.push_str(note);
                    }
                    self.recording.message = Some(message);
                    self.recording.phase = Phase::Idle;
                }
            }
            _ => {}
        }
    }

    fn refresh_recording_devices(
        &mut self,
        audio: Result<Vec<AudioDeviceInfo>, String>,
        midi: Result<ndms_io::MidiInventory, String>,
    ) {
        self.recording.message = audio.as_ref().err().cloned();
        self.recording.set_audio_inventory(audio.ok());
        self.settings.set_midi_inventory(midi);
    }

    fn record_target(&mut self) -> RecordTarget {
        let Some(workspace) = &self.workspace else {
            return RecordTarget::Current;
        };
        if self.recording.settings.session_slots
            || self.playback.listener_session_clock().is_some()
            || self.playback.playing
                && self
                    .playback
                    .slot_start_clock(&workspace.session)
                    .is_some_and(|clock| clock.session_slots_active)
        {
            return RecordTarget::Current;
        }
        self.recording.arrangement_target(workspace)
    }

    /// Nota arms the row, tries again and says why the take cannot start
    /// (TransportViewModel.cs 217-235).
    fn arm_without_input(&mut self, track: TrackId, ctx: &Context) {
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let session = &mut workspace.session;
        let edit = Command::SetArmed { track, value: true };
        match session.apply_manual(session.stamp(), &[edit]) {
            Ok(_) => self.revision_changed(ctx),
            Err(error) => return self.error("Could not arm the track", error),
        }
        if let Err(reason) = self.recording.settings.input_device() {
            self.status(reason);
        }
    }

    fn start_from_transport(&mut self, ctx: &Context) -> Result<(), String> {
        if self.playback.connecting_output() {
            return Err("Wait for the audio output connection before recording.".into());
        }
        if let RecordTarget::Arm(track) = self.record_target() {
            let workspace = self
                .workspace
                .as_mut()
                .expect("record target has a project");
            let session = &mut workspace.session;
            let connected = self.playback.studio_ready(session);
            let intent = if self.playback.playing {
                Intent::Rolling
            } else {
                Intent::Existing
            };
            let before = crate::playback::RoutingEdit::before(session);
            let stamp = session
                .apply_manual(session.stamp(), &[Command::SetArmed { track, value: true }])
                .map_err(|error| error.to_string())?;
            let change = Self::classify_edit(Some(before), session);
            self.revision_changed_for_graph(ctx, change);
            self.playback.record_armed_a_track();
            if connected {
                self.recording.phase = Phase::Preparing(stamp, intent);
                return Ok(());
            }
        }
        self.authorize_recording(ctx, Intent::Existing)
    }

    fn authorize_recording(&mut self, ctx: &Context, intent: Intent) -> Result<(), String> {
        if self.playback.connecting_output() {
            return Err("Wait for the audio output connection before recording.".into());
        }
        let finished = self.finish_parameter_recording(ctx);
        self.tempo_recording.end_recording();
        if !finished {
            return Err("Finish the current automation pass before recording.".into());
        }
        self.recording.sync_asio_input(self.playback.asio_input());
        let workspace = self
            .workspace
            .as_ref()
            .ok_or("Open or create a project first.")?;
        let stamp = workspace.session.stamp();
        let intent = if matches!(intent, Intent::Existing)
            && !self.recording.settings.session_slots
            && self.playback.playing
        {
            Intent::Rolling
        } else {
            intent
        };
        let listener_faders = !self.scripts.mix_previews(&workspace.session).is_empty();
        let hardware = match intent {
            Intent::Existing | Intent::Rolling => {
                if self.recording.settings.session_slots {
                    false
                } else {
                    capture::arrangement_bus(&workspace.session, &self.recording.settings)?;
                    capture::has_armed_hardware(
                        &workspace.session,
                        &self.recording.input_settings(&self.settings.current),
                    )
                }
            }
            Intent::Slot { track, scene } => {
                let plan = self.plan_slot(track, scene)?.0;
                let session = &self
                    .workspace
                    .as_ref()
                    .ok_or("Open or create a project first.")?
                    .session;
                plan.kind == ndms_session::SessionTakeKind::Audio
                    && capture::slot_bus(session, plan.track_index)?.is_none()
            }
        };
        self.midi_monitor.cancel_profile_setup();
        if listener_faders {
            self.playback.clear_mix_previews();
        }
        // The take keeps the saved clock and revision, so the listeners wait for its end.
        if let Some(workspace) = &self.workspace {
            self.scripts.pause_listeners(&workspace.session);
        }
        if hardware && self.recording.default_input_unknown() {
            self.recording
                .find_default_input(self.playback.asio_input());
        }
        // `Capture::start` says why the input is missing, and records the armed MIDI tracks.
        let without_input = hardware
            && self.midi_goes_on(intent)
            && (self.recording.input_settings(&self.settings.current))
                .input_device()
                .is_err();
        let receive = if hardware && !without_input {
            self.request_recording_permission(ctx)?
        } else if self.playback.listener_restore_pending() {
            // No input permission is required. Wait only for the original playback clock.
            self.recording.permission_attempt = self.recording.permission_attempt.wrapping_add(1);
            let (send, receive) = mpsc::channel();
            let _ = send.send(Ok(()));
            receive
        } else {
            return self.start_intent(stamp, intent);
        };
        self.recording.phase = Phase::Authorizing(receive, stamp, intent);
        Ok(())
    }

    /// Whether an Arrangement take has MIDI tracks to record without the audio input.
    fn midi_goes_on(&self, intent: Intent) -> bool {
        matches!(intent, Intent::Existing | Intent::Rolling)
            && self.workspace.as_ref().is_some_and(|workspace| {
                crate::song::array(&workspace.session.document().manifest()["tracks"])
                    .iter()
                    .any(|track| track["armed"] == true && track["type"] == 1)
            })
    }

    fn request_recording_permission(
        &mut self,
        ctx: &Context,
    ) -> Result<mpsc::Receiver<Result<(), ndms_io::IoError>>, String> {
        if self.recording.monitor.pending() {
            return Err(
                "Wait for input monitoring permission or cancel it before recording.".into(),
            );
        }
        let receive = self.request_input_permission(ctx)?;
        self.recording.permission_attempt = self.recording.permission_attempt.wrapping_add(1);
        Ok(receive)
    }

    fn request_input_permission(
        &self,
        ctx: &Context,
    ) -> Result<mpsc::Receiver<Result<(), ndms_io::IoError>>, String> {
        self.recording
            .input_settings(&self.settings.current)
            .input_device()?;
        let (send, receive) = mpsc::channel();
        #[cfg(test)]
        if self.recording.settings.test_device.is_some() {
            let _ = send.send(Ok(()));
            return Ok(receive);
        }
        let ctx = ctx.clone();
        ndms_io::InputDevice::request_permission(move |result| {
            let _ = send.send(result);
            ctx.request_repaint();
        });
        Ok(receive)
    }

    fn start_intent(&mut self, expected: Stamp, intent: Intent) -> Result<(), String> {
        match intent {
            Intent::Rolling if !self.playback.playing => {
                Err("Playback stopped before recording started. Press Record again.".into())
            }
            Intent::Existing | Intent::Rolling => {
                self.start_recording(expected, self.playback.beat, false)
            }
            Intent::Slot { track, scene } => self.start_slot_recording(expected, track, scene),
        }
    }

    fn start_recording(
        &mut self,
        expected: Stamp,
        beat: f64,
        rolling_retake: bool,
    ) -> Result<(), String> {
        let workspace = self
            .workspace
            .as_ref()
            .ok_or("Open or create a project first.")?;
        if workspace.session.stamp() != expected {
            return Err("The project changed before recording started. Press Record again.".into());
        }
        let root = self
            .recording
            .recovery_root
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("ndms-recordings"));
        let input_settings = self.recording.input_settings(&self.settings.current);
        let origin = Origin::from_session(&workspace.session);
        let session_clock = self.playback.slot_start_clock(&workspace.session);
        let performance_only = self.recording.settings.session_slots
            || session_clock.as_ref().is_some_and(|clock| {
                self.playback.playing
                    && (clock.session_slots_active
                        || self.playback.listener_session_clock().is_some())
                    && !crate::song::array(&workspace.session.document().manifest()["tracks"])
                        .iter()
                        .any(is_armed_input)
            });
        // A performance take opens a Session pass even while no slot can sound yet.
        // EngineRecording.cpp starts one without asking for a Session clock.
        let follow_session = performance_only
            || session_clock.is_some() && session_can_play(workspace.session.document().manifest());
        if performance_only {
            if !self.playback.playing {
                return Err("Start playback before recording Session launches.".into());
            }
            // Leave room for the pass boundary and every slot already playing at that sample.
            for _ in 0..1024 {
                let Some(event) = self.playback.recording_session_event() else {
                    break;
                };
                self.playback.accept_scene_snapshot_event(event);
            }
        }
        let (mut capture, source) = if self.playback.playing {
            let plan = self
                .playback
                .plan_arrangement_rolling(&workspace.session, rolling_retake.then_some(beat))?;
            let (target, bus) = if performance_only {
                (capture::Target::Performance(plan), None)
            } else {
                let bus = capture::arrangement_bus(&workspace.session, &input_settings)?;
                (
                    capture::Target::Rolling {
                        plan,
                        bus: bus.is_some(),
                    },
                    bus,
                )
            };
            let (mut capture, monitor) = Capture::start(
                &root,
                origin,
                &workspace.session,
                &input_settings,
                self.playback.record_monitor_rate(),
                target,
            )?;
            self.start_monitored_arrangement(
                &mut capture,
                monitor,
                bus.is_some(),
                |capture, playback| capture.arm_rolling(playback, bus, follow_session),
            )?;
            (capture, bus)
        } else {
            let bars = self.recording.settings.count_in_bars;
            let source = capture::arrangement_bus(&workspace.session, &input_settings)?;
            // A zero-bar lead-in still starts all inputs on the first rendered sample.
            let count_in = (bars != 0
                || follow_session
                || source.is_some()
                || self.playback.plays_recorded_sources(&workspace.session))
            .then(|| {
                self.playback
                    .plan_arrangement_count_in(&workspace.session, beat, bars)
            })
            .transpose()?;
            let monitor_rate = self.playback.record_monitor_rate();
            let bus = source
                .map(|source| {
                    self.playback
                        .prepare_arrangement_bus(&workspace.session, source)
                })
                .transpose()?;
            let mixed = bus.is_some();
            let (mut capture, monitor) = Capture::start(
                &root,
                origin,
                &workspace.session,
                &input_settings,
                monitor_rate,
                capture::Target::Arrangement {
                    beat,
                    bus,
                    count_in,
                },
            )?;
            self.start_monitored_arrangement(&mut capture, monitor, mixed, |capture, playback| {
                if capture.owns_count_in_transport() {
                    capture.arm_stopped(playback, follow_session)?;
                }
                Ok(())
            })?;
            (capture, source)
        };
        if capture.takes_parameters() {
            self.midi_monitor.end_automation_pass();
        }
        if let Some(note) = &capture.report().input_note {
            self.status(note.clone());
        }
        capture.hold(&self.playback.held_presses());
        self.recording.phase = Phase::Capturing(Box::new(capture));
        if let Some(workspace) = &self.workspace {
            self.playback.follow_take(&workspace.session, source);
        }
        Ok(())
    }

    fn start_monitored_arrangement(
        &mut self,
        capture: &mut Capture,
        monitor: Option<Vec<ndms_io::OutputMonitor>>,
        has_bus: bool,
        start: impl FnOnce(&mut Capture, &mut Playback) -> Result<(), String>,
    ) -> Result<(), String> {
        let recovery = |error: &str| {
            format!(
                "{error} Recovery journal: {}",
                capture.directory().display()
            )
        };
        if let Some(monitor) = monitor {
            // The callback observes transport control before consuming the monitor queue.
            let result = self.playback.set_record_monitor(Some(monitor));
            if has_bus && let Err(error) = &result {
                return Err(recovery(error));
            }
            capture.monitor_result(result);
        }
        if let Err(error) = start(capture, &mut self.playback) {
            if capture.monitoring() {
                let _ = self.playback.set_record_monitor(None);
            }
            return Err(format!(
                "{error} Recovery journal: {}",
                capture.directory().display()
            ));
        }
        Ok(())
    }

    /// Read the Session events that no take needs. A take without a Session pass still learns
    /// from them where a new tempo started to play.
    pub(crate) fn drain_session_events(&mut self) {
        if self.recording.session_capture() || self.recording.awaits_tempo() {
            return;
        }
        while let Some(event) = self.playback.recording_session_event() {
            self.playback.accept_scene_snapshot_event(event);
        }
    }

    fn poll_session_capture(&mut self) {
        if self.recording.slot_take_in_progress() {
            self.poll_slot_tempo();
            return;
        }
        let Phase::Capturing(capture) = &mut self.recording.phase else {
            return;
        };
        let Some(request) = capture.session_request() else {
            if capture.awaits_tempo() && capture.follows_graph() {
                while let Some(event) = self.playback.recording_session_event() {
                    self.playback.accept_scene_snapshot_event(event);
                    capture.session_event(event);
                }
                capture.session_loss(self.playback.recording_session_loss());
            }
            return;
        };
        for _ in 0..1024 {
            let Some(event) = self.playback.recording_session_event() else {
                break;
            };
            capture.session_event(event);
        }
        let loss = self.playback.recording_session_loss();
        match self
            .playback
            .recording_session_clock(request, capture.tempo_graphs())
        {
            Some((rate, Some(frame))) => capture.session_position(Some((rate, frame)), loss),
            Some((_, None)) => {}
            None => capture.session_position(None, loss),
        }
        if !self.playback.playing && capture.performance_only() {
            capture.request_stop();
        }
    }

    pub(crate) fn recording_tick(&mut self, ctx: &Context) {
        self.sync_live_monitor(ctx);
        self.recording_tick_with(ctx, Capture::start, |finalize, ctx| {
            let (send, receive) = mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = send.send(finalize.finish());
                ctx.request_repaint();
            });
            receive
        });
        self.update_loop_preview(ctx);
        self.commit_recording_arms(ctx, None);
        self.commit_tapped_tempo(ctx);
        self.finish_mcp_stops();
    }

    fn recording_tick_with(
        &mut self,
        ctx: &Context,
        open_slot: slot::OpenSlotCapture,
        mut finalize: impl FnMut(capture::Finalize, &Context) -> mpsc::Receiver<Finished>,
    ) {
        self.pass_on_routed_midi();
        self.recording.poll_retired_slot_takes();
        self.tick_slot_landing();
        self.check_mcp_recording_authorization();
        self.poll_slot_join_authorization();
        self.place_launched_slots();
        self.tick_joined_slots(ctx, &mut finalize);
        if let Phase::Preparing(expected, intent) = self.recording.phase {
            let readiness = self
                .workspace
                .as_ref()
                .filter(|w| w.session.stamp() == expected)
                .map(|w| self.playback.graph_readiness(&w.session));
            if readiness == Some(GraphReadiness::Preparing) {
                ctx.request_repaint_after(Duration::from_millis(12));
                return;
            }
            self.recording.phase = Phase::Idle;
            self.recording.message = if readiness != Some(GraphReadiness::Ready)
                || matches!(intent, Intent::Rolling) != self.playback.playing
            {
                Some("Playback changed before recording started. Press Record again.".into())
            } else {
                self.authorize_recording(ctx, intent).err()
            };
        }
        if let Phase::Authorizing(receiver, expected, intent) = &self.recording.phase {
            if self.playback.listener_restore_pending() {
                if !self.playback.preparing
                    && let Some(error) = &self.playback.error
                {
                    self.recording.message =
                        Some(format!("Could not restore playback for recording. {error}"));
                    self.recording.phase = Phase::Idle;
                    self.finish_mcp_authorization(Err(ndms_mcp::HostRequestError::Unavailable));
                } else {
                    ctx.request_repaint_after(Duration::from_millis(10));
                }
                return;
            }
            let (expected, intent) = (*expected, *intent);
            match receiver.try_recv() {
                Ok(result) => {
                    self.recording.phase = Phase::Idle;
                    let result = match result {
                        Err(error) if self.midi_goes_on(intent) => {
                            self.recording.settings.input_denied = Some(error.to_string());
                            Ok(())
                        }
                        result => result.map_err(|error| error.to_string()),
                    };
                    let result = result.and_then(|()| self.start_intent(expected, intent));
                    self.recording.settings.input_denied = None;
                    self.finish_mcp_authorization(
                        result
                            .as_ref()
                            .map(|_| ())
                            .map_err(|_| ndms_mcp::HostRequestError::Unavailable),
                    );
                    self.recording.message = result.err();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.recording.phase = Phase::Idle;
                    self.finish_mcp_authorization(Err(ndms_mcp::HostRequestError::Unavailable));
                    self.recording.message = Some("Microphone permission did not complete.".into());
                }
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        self.poll_session_capture();
        self.poll_take_tempo();
        self.poll_slot_recording();
        let awaiting_slot_retry = self.recording.awaiting_slot_retry();
        if let Phase::Capturing(capture) = &mut self.recording.phase {
            capture.poll_arrangement_count_in(&mut self.playback);
            capture.poll_rolling(&mut self.playback);
            if !self.playback.playing {
                capture.arrangement_output_stopped(self.playback.error.as_deref());
            }
            if capture.tick()
                && !awaiting_slot_retry
                && !(self
                    .recording
                    .retry
                    .as_ref()
                    .is_some_and(retry::Retry::live_slot)
                    && self
                        .recording
                        .joined_slots
                        .iter()
                        .any(|slot| slot.capture().is_some()))
            {
                if let Some(active) = &mut self.recording.active_slot
                    && active.count_in_clock.is_some()
                {
                    active.cancel_waiting(&mut self.playback, capture);
                }
                let Phase::Capturing(capture) = std::mem::take(&mut self.recording.phase) else {
                    unreachable!();
                };
                let journal = capture.directory().to_owned();
                let mut capture = capture;
                if capture.takes_parameters() {
                    self.finish_take_parameters(&mut capture, ctx);
                }
                if capture.monitoring()
                    && let Err(error) = self.playback.set_record_monitor(None)
                {
                    capture.monitor_result(Err(error));
                }
                if capture.rolling() {
                    self.playback.finish_arrangement_rolling();
                }
                if let Some((frame, beat)) = capture.arrangement_bus_start() {
                    if self
                        .recording
                        .retry
                        .as_ref()
                        .is_some_and(|retry| !retry.transport_current(&self.playback))
                    {
                        self.cancel_retry();
                        self.playback.finish_arrangement_rolling();
                    } else {
                        self.playback.stop_arrangement_bus(frame, beat);
                        if let Some(retry) = &mut self.recording.retry {
                            retry.pin_transport(&self.playback);
                            retry.await_output_stop();
                        }
                    }
                }
                if self.recording.active_slot.is_none() {
                    self.playback.leave_take();
                }
                let mut stopped = capture.stop_streams();
                if self.recording.retry.is_none()
                    && let Some(origin) = stopped.arrangement_origin_mut()
                {
                    self.commit_recording_arms(ctx, Some(origin));
                }
                let receive = finalize(stopped, ctx);
                if self
                    .recording
                    .retry
                    .as_ref()
                    .is_some_and(retry::Retry::live_slot)
                {
                    let retry = self.recording.retry.take().expect("live Session retry");
                    self.restart_live_slot(retry, receive, journal, open_slot);
                } else {
                    self.recording.phase = Phase::Finishing(receive, journal);
                }
            }
            ctx.request_repaint_after(Duration::from_millis(12));
        }

        if matches!(self.recording.phase, Phase::Finishing(..))
            && self.recording.retry.as_ref().is_some_and(|retry| {
                retry.defers_restart(std::time::Instant::now(), || {
                    self.playback.arrangement_callback_playing()
                })
            })
        {
            ctx.request_repaint_after(Duration::from_millis(12));
            return;
        }
        // A tempo set just before the retry still has to reach the output.
        if matches!(self.recording.phase, Phase::Finishing(..))
            && self
                .recording
                .retry
                .as_ref()
                .is_some_and(|retry| !retry.cancelled())
            && self.workspace.as_ref().is_some_and(|workspace| {
                self.playback.graph_readiness(&workspace.session) == GraphReadiness::Preparing
            })
        {
            ctx.request_repaint_after(Duration::from_millis(12));
            return;
        }

        match &self.recording.phase {
            // Committing the take would invalidate the stamp of a request that is being answered.
            Phase::Finishing(..)
                if self.recording.active_slot.is_some()
                    && self.playback.pending_mcp_session_request() =>
            {
                ctx.request_repaint_after(Duration::from_millis(12));
            }
            Phase::Finishing(receiver, journal) => match receiver.try_recv() {
                Ok(finished) => {
                    let journal = journal.clone();
                    let Some(finished) = self.land_on_edited_project(ctx, finished) else {
                        return;
                    };
                    self.recording.open = true;
                    if let Some(retry) = self.recording.retry.take() {
                        self.finish_retry(retry, finished, &journal);
                        return;
                    }
                    if let Some(active) = self.recording.active_slot.take() {
                        self.recording.phase = Phase::Idle;
                        self.finish_slot_recording(ctx, active, finished, &journal);
                        self.clear_finished_slot_take();
                        return;
                    }
                    let empty = finished.captured_nothing();
                    let journal = journal.clone();
                    self.recording.phase = match finished.recording {
                        Ok(recording)
                            if finished.report.count_in_cancelled
                                || finished.report.rolling_cancelled
                                || recording.takes().is_empty()
                                    && finished.report.problem.is_some() =>
                        {
                            let outcome = if finished.report.count_in_cancelled {
                                "Arrangement recording canceled during the count-in."
                            } else if finished.report.rolling_cancelled
                                && finished.report.problem.is_none()
                            {
                                "Arrangement recording canceled before the playback boundary."
                            } else {
                                finished
                                    .report
                                    .problem
                                    .as_deref()
                                    .unwrap_or("No take was recorded.")
                            };
                            self.recording.message =
                                Some(format!("{outcome} Recovery journal: {}", journal.display()));
                            Phase::Idle
                        }
                        Ok(recording) => {
                            self.recording.message = finished.report.problem.clone().or_else(|| {
                                finished.prepared.is_none().then(|| {
                                    "The project is unchanged. Review the recording before saving it separately.".into()
                                })
                            });
                            let mut review = Box::new(Review {
                                origin: finished.origin,
                                recording,
                                report: finished.report,
                                applied: None,
                            });
                            if let Some(prepared) = finished.prepared {
                                self.apply_take(ctx, &mut review, prepared);
                            }
                            if review.applied.is_some() {
                                self.recording.take_settled(&journal);
                            }
                            Phase::Review(review)
                        }
                        Err(error) => {
                            self.recording.message = Some(format!(
                                "Could not finalize recording. {error}. Recovery journal: {}",
                                journal.display()
                            ));
                            Phase::Idle
                        }
                    };
                    if empty {
                        self.recording.take_settled(&journal);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if let Some(retry) = self.recording.retry.take() {
                        retry.finish_failed();
                    }
                    self.recording.active_slot = None;
                    self.recording.message = Some(format!(
                        "The recording worker stopped. Recovery journal: {}",
                        journal.display()
                    ));
                    self.clear_finished_slot_take();
                    self.recording.phase = Phase::Idle;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Phase::Saving(receiver, journal) => match receiver.try_recv() {
                Ok(saved) => self.finish_recording_save(ctx, saved),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.recording.message = Some(format!(
                        "The save worker stopped. Recovery journal: {}",
                        journal.display()
                    ));
                    self.recording.phase = Phase::Idle;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            _ => {}
        }
    }

    fn change_take(&mut self, ctx: &Context, selection: Option<usize>) {
        let Phase::Review(review) = &mut self.recording.phase else {
            return;
        };
        if let Some(index) = selection {
            if let Err(error) = review.recording.select_take(index) {
                self.recording.message = Some(error.to_string());
                return;
            }
        } else if review.recording.discard_latest_take() {
            review
                .origin
                .parameters
                .remove(&review.recording.takes().len());
            self.recording.message =
                Some("Latest take excluded. Its recovery files are retained.".into());
        } else {
            return;
        }
        let Some(stamp) = review.applied else { return };
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        if workspace.session.stamp() != stamp {
            self.recording.message =
                Some("Project changed. This selection can only be saved separately.".into());
            return;
        }
        if review.recording.takes().is_empty() {
            if let Err(error) = workspace.session.undo(stamp) {
                self.recording.message = Some(error.to_string());
                return;
            }
            workspace.assets.refresh(workspace.session.document(), ctx);
            workspace.refresh();
            self.playback.update_graph(ctx, &workspace.session);
            return;
        }
        let Phase::Review(mut review) = std::mem::take(&mut self.recording.phase) else {
            unreachable!()
        };
        let prepared = review.origin.prepare_edit(&review.recording);
        self.apply_take(ctx, &mut review, prepared);
        self.recording.phase = Phase::Review(review);
    }

    fn apply_take(
        &mut self,
        ctx: &Context,
        review: &mut Review,
        prepared: Result<PreparedTake, RecordingError>,
    ) {
        let result = prepared
            .map_err(|error| error.to_string())
            .and_then(|(edit, pass)| {
                let workspace = self
                    .workspace
                    .as_mut()
                    .ok_or("The original project is no longer open.")?;
                let stamp = review
                    .origin
                    .parameter_snapshot
                    .commit_recording(&mut workspace.session, edit, review.applied)
                    .map_err(|error| error.to_string())?;
                workspace.assets.refresh(workspace.session.document(), ctx);
                workspace.refresh();
                workspace
                    .arrangement
                    .select_recorded(&workspace.session, &workspace.song, &pass);
                self.playback.update_graph(ctx, &workspace.session);
                Ok(stamp)
            });
        self.recording.message = Some(match result {
            Ok(stamp) => {
                review.applied = Some(stamp);
                let added = "Recording added to this project. Undo removes the take.";
                match lost_input::describe(&review.origin, &review.recording) {
                    Some(lost) => format!("{added} {lost}"),
                    None => added.into(),
                }
            }
            Err(error) => format!(
                "Recording could not be applied. {error} Recovery journal: {}",
                review.recording.directory().display()
            ),
        });
    }

    fn save_recording(&mut self, ctx: &Context) {
        let Phase::Review(review) = &self.recording.phase else {
            return;
        };
        if review.recording.takes().is_empty() {
            return;
        }
        let suggestion = format!("{} recording", self.title());
        let Some(destination) = files::choose_destination(
            "Save recording to a new project",
            &suggestion,
            "nota",
            self.parent(),
        ) else {
            return;
        };
        let Phase::Review(review) = std::mem::take(&mut self.recording.phase) else {
            unreachable!();
        };
        let journal = review.recording.directory().to_owned();
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        let record_version = self.settings.current.record_version_history;
        std::thread::spawn(move || {
            let document = review.save_to(&destination, record_version);
            let _ = send.send(Saved { review, document });
            ctx.request_repaint();
        });
        self.recording.phase = Phase::Saving(receive, journal);
        self.recording.message = None;
    }

    fn finish_recording_save(&mut self, ctx: &Context, saved: Saved) {
        let (document, pass) = match saved.document {
            Ok(document) => document,
            Err(error) => {
                self.recording.message = Some(format!("Could not save recording. {error}"));
                self.recording.phase = Phase::Review(saved.review);
                return;
            }
        };
        let path = document.root().to_owned();
        let adopted = if let Some(workspace) = &mut self.workspace {
            let adopted = match saved.review.applied {
                Some(stamp) if stamp == workspace.session.stamp() => {
                    workspace.session.mark_saved_as(document)
                }
                Some(_) => Err(ndms_session::SessionError::SavedDocumentMismatch),
                None => workspace
                    .session
                    .adopt_recorded_pass(saved.review.origin.stamp, document, &pass)
                    .map(|_| ()),
            };
            adopted
                .map(|_| {
                    workspace.assets.refresh(workspace.session.document(), ctx);
                    workspace.refresh();
                    workspace.arrangement.select_recorded(
                        &workspace.session,
                        &workspace.song,
                        &pass,
                    );
                    self.playback.update_graph(ctx, &workspace.session);
                })
                .map_err(|error| error.to_string())
        } else {
            Err("The recording’s original session is no longer open.".into())
        };
        self.remember(path.clone());
        self.recording.message = Some(match adopted {
            Ok(()) => {
                self.update_save_location(true);
                format!("Saved recording to {}", path.display())
            }
            Err(error) => format!("Saved a separate project at {}. {error}", path.display()),
        });
        self.recording.phase = Phase::Idle;
    }
}

impl RecordingState {
    fn draw_content(
        &mut self,
        ui: &mut Ui,
        workspace: Option<&Workspace>,
        playback: &Playback,
        settings: &AppSettings,
        actions: &mut Vec<Action>,
    ) {
        if let Some(message) = &self.message {
            ui.label(message);
            self.draw_previous_take(ui, actions);
            ui.separator();
        }
        self.draw_monitoring(ui, workspace, playback, &settings.current, actions);
        match &self.phase {
            Phase::Idle | Phase::Finishing(..) if !self.joined_slots.is_empty() => {
                if self.slot_indicator().is_some() {
                    if ui.add(primary_button("Stop recording")).clicked() {
                        actions.push(Action::Recording(RecordingAction::Stop));
                    }
                } else {
                    ui.label(loc("Finalizing recorded takes…"));
                }
            }
            Phase::Idle => {
                if let Some(workspace) = workspace {
                    self.draw_setup(ui, workspace, playback, settings, actions);
                }
            }
            Phase::Preparing(..) | Phase::Authorizing(..) => {
                ui.label(if matches!(self.phase, Phase::Preparing(..)) {
                    "Preparing the armed track…"
                } else {
                    "Preparing recording…"
                });
                if ui.add(quiet_button(loc("Cancel recording"))).clicked() {
                    actions.push(Action::Recording(RecordingAction::Stop));
                }
            }
            Phase::Capturing(capture) => {
                ui.label(strong(
                    if capture.stopping() {
                        "Stopping"
                    } else if capture.count_in_waiting() {
                        "Counting in"
                    } else if capture.rolling_waiting() {
                        "Waiting for playback"
                    } else if capture.awaiting_punch() {
                        "Waiting for punch in"
                    } else {
                        "Recording"
                    },
                    18.0,
                ));
                ui.label(crate::theme::digits(
                    format!("{:.2} s", capture.elapsed()),
                    24.0,
                ));
                let stats = capture.stats();
                ui.label(secondary(format!(
                    "Device dropouts: {} frames    ·    Audio queue: {} lost frames    ·    MIDI queue: {} lost events",
                    capture.report().device_lost,
                    stats.dropped_audio_frames,
                    stats.dropped_midi_events,
                )));
                if capture.report().bus_dropped > 0 {
                    ui.label(
                        RichText::new(format!(
                            "Internal bus replaced {} dropped frames with silence",
                            capture.report().bus_dropped
                        ))
                        .color(role("Warning")),
                    );
                }
                draw_monitor_status(ui, capture.report(), capture.monitoring());
                if ui
                    .add_enabled(!capture.stopping(), primary_button("Stop recording"))
                    .clicked()
                {
                    actions.push(Action::Recording(RecordingAction::Stop));
                }
                if (self.active_slot.is_some() || capture.arrangement_beat().is_some())
                    && ui
                        .add_enabled(self.can_retry_take(), quiet_button(loc("Retry take")))
                        .clicked()
                {
                    actions.push(Action::Recording(RecordingAction::RetryTake));
                }
            }
            Phase::Finishing(..) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(loc("Finalizing recorded takes…"));
                });
            }
            Phase::Review(review) => Self::draw_review(ui, review, actions),
            Phase::Saving(..) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(loc("Saving to a new project…"));
                });
            }
        }
    }

    fn draw_setup(
        &mut self,
        ui: &mut Ui,
        workspace: &Workspace,
        playback: &Playback,
        settings: &AppSettings,
        actions: &mut Vec<Action>,
    ) {
        let preferences = &settings.current;
        let playing = playback.playing;
        let gamepad = preferences.gamepad_input_enabled();
        let language = preferences.ui_language();
        self.show_count_in(ui, language);
        ui.checkbox(&mut self.settings.session_slots, "Record Session launches");
        if self.settings.session_slots {
            ui.label(secondary(
                loc("Captures Session launches activated by playback and places them in the Arrangement."),
            ));
            if ui
                .add_enabled(playing, primary_button("Record Session"))
                .on_disabled_hover_text(loc("Start playback, then record before launching slots."))
                .clicked()
            {
                actions.push(Action::Recording(RecordingAction::Start));
            }
            return;
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(strong(loc("Input devices"), 16.0));
            if ui.add(quiet_button(loc("Refresh devices"))).clicked() {
                actions.push(Action::Recording(RecordingAction::Refresh));
            }
        });
        let asio = playback.asio_input();
        self.draw_devices(ui, asio, settings, actions);
        ui.separator();
        ui.label(strong(loc("Track arming"), 16.0));
        ui.checkbox(&mut self.settings.multi_audio_routes, loc("Record multiple audio routes"))
            .on_hover_text(
                loc("Allow physical inputs and one internal bus in the same take, with more than one destination. By default, the first armed audio track chooses the input mode."),
            );
        let available = self.input_layout(asio, preferences);
        let has_input_device = available.is_some() || self.default_input_unknown();

        let manifest = workspace.session.document().manifest();
        let selection = capture::AudioSelection::arrangement(
            crate::song::array(&manifest["tracks"]),
            &self.settings,
        );
        let mut audio_armed = false;
        let mut physical_armed = false;
        let mut disabled_armed = false;
        let mut midi_armed = false;
        let mut virtual_input = false;
        let mut routed_input = false;
        let mut error = None;
        for track in &workspace.song.tracks {
            if !matches!(track.kind, "Audio" | "MIDI") {
                continue;
            }
            let Some(index) = workspace.session.track_index(track.id) else {
                continue;
            };
            let data = &manifest["tracks"][index];
            let armed = data["armed"].as_bool().unwrap_or(false);
            let mut changed = armed;
            ui.push_id(track.id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .checkbox(&mut changed, format!("Arm {}", track.title))
                        .changed()
                    {
                        let session = &workspace.session;
                        let commands = crate::mixer::group_link::GroupLinks::read(session)
                            .arm_click(ui,track.id);
                        actions.push(Action::PanelCommands(session.stamp(), commands));
                    }
                    ui.label(secondary(track.kind));
                    if track.kind == "Audio" {
                        let (source, problem) =
                            draw_channels(ui, (track.id, index), data, workspace, available, language, actions);
                        let physical = matches!(source, Some(AudioSource::Physical(..)));
                        if physical || matches!(source, Some(AudioSource::Bus(ndms_engine::NodeId::Track(_)))) {
                            let mut monitor = data["monitor"].as_bool().unwrap_or(false);
                            if ui
                                .checkbox(&mut monitor, "Input monitoring")
                                .on_hover_text(if physical {
                                    "Listen while recording, or allow live input monitoring to listen at any time."
                                } else {
                                    "Monitor the source through this track during playback"
                                })
                                .changed()
                            {
                                actions.push(Action::Commands(vec![Command::SetInputMonitor {
                                    track: track.id,
                                    value: monitor,
                                }]));
                            }
                        }
                        if armed && physical && data["monitor"] != true {
                            self.draw_armed_input_level(ui, index, workspace.session.stamp());
                        }
                        if armed && !selection.includes(index, data) {
                            ui.label(secondary(loc("Skipped for this take")))
                                .on_hover_text(loc("The first armed audio track chooses the input mode."));
                        } else if armed {
                            if let (Some(AudioSource::Physical(first, width)), Some(layout)) =
                                (source, available)
                                && !layout.allows(first, width)
                            {
                                ui.label(secondary(loc("Skipped for this take")));
                                disabled_armed = true;
                            } else {
                                audio_armed = true;
                                physical_armed |= physical;
                                error = error.or(problem);
                            }
                        }
                    } else if armed {
                        midi_armed = true;
                        routed_input |= crate::playback::routed_midi::listens(crate::song::array(&manifest["tracks"]), index);
                        virtual_input |= ndms_session::MidiInputRouting::from_track(data).channels_for(None) & 1 != 0;
                    }
                });
                draw_saved_takes(ui, track.id, data, actions);
            });
        }

        ui.separator();
        if virtual_input {
            ui.label(secondary(if gamepad {
                "Computer keyboard and gamepad notes record on armed MIDI tracks with All inputs and channel 1 enabled."
            } else {
                "Play the computer keyboard to record on armed MIDI tracks with All inputs and channel 1 enabled. See Settings for the note keys."
            }));
            ui.label(secondary(loc(
                "Paired Remote players use the MIDI input of their target track.",
            )));
        }
        if physical_armed {
            ui.collapsing(loc("Physical latency correction"), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(loc("Calibrated input frames"));
                    ui.add(egui::DragValue::new(&mut self.settings.delay_in).range(0..=96_000));
                    ui.label(loc("Output frames"));
                    ui.add(egui::DragValue::new(&mut self.settings.delay_out).range(0..=96_000));
                });
                ui.label(secondary(loc("Enter the remaining delay in frames at the current sample rate. Zero turns off manual correction.")));
                if self.settings.audio_device.as_deref().is_some_and(|id| id.starts_with("asio:")) {
                    ui.label(secondary(loc("ASIO timing already includes the latencies reported by the driver. If you previously entered the full round trip, recalibrate from zero.")));
                }
            });
        }
        ui.collapsing(loc("Punch and loop"), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.settings.punch_enabled, loc("Punch"));
                ui.add_enabled(
                    self.settings.punch_enabled,
                    egui::DragValue::new(&mut self.settings.punch_in)
                        .range(0.0..=512.0)
                        .speed(0.1)
                        .prefix("In +")
                        .suffix(" beats"),
                );
                ui.add_enabled(
                    self.settings.punch_enabled,
                    egui::DragValue::new(&mut self.settings.punch_out)
                        .range(0.0..=512.0)
                        .speed(0.1)
                        .prefix("Out +")
                        .suffix(" beats"),
                );
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.settings.loop_enabled, loc("Loop takes"));
                ui.add_enabled(
                    self.settings.loop_enabled,
                    egui::DragValue::new(&mut self.settings.loop_beats)
                        .range(0.125..=512.0)
                        .speed(0.1)
                        .suffix(" beats per take"),
                );
            });
            ui.label(secondary(loc(
                "Punch offsets are measured from the playhead.",
            )));
        });

        let playing_session = playback.listener_session_clock().is_some();
        let auto_arm =
            !playing_session && matches!(self.arrangement_target(workspace), RecordTarget::Arm(_));
        let blocked = if !audio_armed && !midi_armed && !playing_session && !auto_arm {
            Some(if disabled_armed {
                "All armed audio inputs are unavailable or switched off."
            } else {
                "Arm an audio or MIDI track."
            })
        } else if physical_armed && !has_input_device && !midi_armed {
            Some("No audio input was found. Connect one or select it in Recording.")
        } else if midi_armed
            && !cfg!(any(
                target_os = "macos",
                target_os = "windows",
                target_os = "linux"
            ))
        {
            Some("Native MIDI recording is unavailable on this platform.")
        } else if midi_armed
            && preferences.approved_midi_ports().next().is_none()
            && !virtual_input
            && !routed_input
        {
            Some("Select a MIDI source.")
        } else {
            error.or_else(|| capture::arrangement_bus(&workspace.session, &self.settings).err())
        };
        ui.horizontal_wrapped(|ui| {
            let hint = preferences
                .ui_language()
                .text("Start the selected inputs from the arrangement playhead");
            let shortcut = preferences.label(ui.ctx(), Shortcut::Record);
            let hint = if shortcut.is_empty() {
                hint.to_owned()
            } else {
                format!("{hint} · {shortcut}")
            };
            if ui
                .add_enabled(blocked.is_none(), primary_button("Record"))
                .on_hover_text(hint)
                .clicked()
            {
                actions.push(Action::Recording(RecordingAction::Start));
            }
            ui.label(secondary(blocked.unwrap_or(if auto_arm {
                "Record arms the selected track or the last recordable track."
            } else {
                "Record opens the selected inputs."
            })));
        });
    }

    fn draw_devices(
        &mut self,
        ui: &mut Ui,
        asio: Option<AsioInput<'_>>,
        settings: &AppSettings,
        actions: &mut Vec<Action>,
    ) {
        let listed = self.devices.is_some();
        let preferences = &settings.current;
        let language = preferences.ui_language();
        let tr = |label| language.text(label);
        if !listed {
            ui.label(secondary(loc(
                "Refresh devices to list system inputs and MIDI sources.",
            )));
        }
        ui.horizontal_wrapped(|ui| {
            self.show_device_picker(ui, asio, language);
            if let Some(device) = self.selected_device(asio) {
                let layout = device.layout;
                if layout.active.is_some() {
                    let channels = (0..layout.channels)
                        .filter(|&first| layout.device_allows(first, 1))
                        .map(|first| (u32::from(first) + 1).to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    ui.label(secondary(format!("Physical inputs · {channels}")));
                } else {
                    ui.label(secondary(format!("{} inputs", layout.channels)));
                }
                if let Some(rate) = device.rate {
                    ui.label(secondary(format!("{rate} Hz")));
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Performance MIDI inputs"));
            if ui
                .add(quiet_button(tr("Choose MIDI inputs in Settings…")))
                .clicked()
            {
                actions.push(Action::Recording(RecordingAction::OpenMidiSettings));
            }
        });
        if let Some(error) = settings.midi_inventory_error() {
            ui.label(RichText::new(error).color(role("Warning")));
        }
        let has_physical_midi = preferences.approved_midi_ports().next().is_some();
        ui.horizontal_wrapped(|ui| {
            if !has_physical_midi {
                ui.label(tr("No physical MIDI inputs enabled."));
            }
            for id in preferences.approved_midi_ports() {
                ui.label(settings.midi_input_label(id));
            }
        });
        if let Some(warning) = preferences.midi_input_limit_warning() {
            ui.label(RichText::new(warning).color(role("Warning")));
        }
        if preferences.gamepad_input_enabled() {
            ui.label(tr("Gamepad input enabled"));
        }
        ui.horizontal_wrapped(|ui| {
            if has_physical_midi {
                egui::ComboBox::from_id_salt("record_midi_channel")
                    .selected_text(if self.settings.midi_channel == 0 {
                        "All MIDI channels".into()
                    } else {
                        format!("MIDI channel {}", self.settings.midi_channel)
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.settings.midi_channel,
                            0,
                            loc("All MIDI channels"),
                        );
                        for channel in 1..=16 {
                            ui.selectable_value(
                                &mut self.settings.midi_channel,
                                channel,
                                crate::settings::loc_format("Channel {0}", &[&channel.to_string()]),
                            );
                        }
                    });
            }
            egui::ComboBox::from_id_salt("record_midi_mode")
                .selected_text(if self.settings.midi_replace {
                    "Replace"
                } else {
                    "Overdub"
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.settings.midi_replace, false, loc("Overdub"));
                    ui.selectable_value(&mut self.settings.midi_replace, true, loc("Replace"));
                });
        });
    }

    fn draw_review(ui: &mut Ui, review: &Review, actions: &mut Vec<Action>) {
        let recording = &review.recording;
        let takes = recording.takes();
        if takes.is_empty() {
            ui.label(strong(loc("No take to save"), 16.0));
        } else {
            ui.label(strong(loc("Recorded takes"), 16.0).color(role("Success")));
        }
        if let Some(lost) = lost_input::describe(&review.origin, recording) {
            ui.label(RichText::new(lost).color(role("Warning")));
        }
        if review.report.device_lost > 0 {
            ui.label(
                RichText::new(format!(
                    "Device dropouts: {} frames",
                    review.report.device_lost
                ))
                .color(role("Warning")),
            );
        }
        if review.report.bus_dropped > 0 {
            ui.label(
                RichText::new(format!(
                    "Internal bus replaced {} dropped frames with silence",
                    review.report.bus_dropped
                ))
                .color(role("Warning")),
            );
        }
        if let Some(note) = review
            .report
            .parameter_recovery_note
            .as_deref()
            .or_else(|| recording.parameter_recovery_issue())
        {
            ui.label(secondary(note).color(role("Warning")));
        }
        draw_monitor_status(ui, &review.report, false);
        let stats = recording.stats();
        if stats.dropped_audio_frames > 0 {
            ui.label(
                RichText::new(format!(
                    "Audio queue dropped {} frames",
                    stats.dropped_audio_frames
                ))
                .color(role("Warning")),
            );
        }
        for (index, take) in takes.iter().enumerate() {
            let missing = take
                .audio
                .iter()
                .map(|audio| audio.missing_frames)
                .sum::<u64>();
            let label = if missing == 0 {
                format!("Take {} · {} frames", index + 1, take.frame_count)
            } else {
                format!(
                    "Take {} · {} frames · {} channel-route frames filled with silence",
                    index + 1,
                    take.frame_count,
                    missing
                )
            };
            if ui
                .selectable_label(recording.selected_take() == Some(index), label)
                .clicked()
            {
                actions.push(Action::Recording(RecordingAction::SelectTake(index)));
            }
        }
        ui.label(secondary(format!(
            "Recovery journal: {}",
            recording.directory().display()
        )));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !takes.is_empty(),
                    primary_button(if review.report.problem.is_some() {
                        "Save partial recording as new project…"
                    } else {
                        "Save recording as new project…"
                    }),
                )
                .clicked()
            {
                actions.push(Action::Recording(RecordingAction::Save));
            }
            if ui
                .add_enabled(!takes.is_empty(), quiet_button(loc("Exclude latest take")))
                .clicked()
            {
                actions.push(Action::Recording(RecordingAction::DiscardLatest));
            }
            if ui
                .add(quiet_button(loc("Keep journal and close review")))
                .clicked()
            {
                actions.push(Action::Recording(RecordingAction::KeepJournal));
            }
        });
    }
}

fn draw_monitor_status(ui: &mut Ui, report: &CaptureReport, live: bool) {
    if let Some(note) = &report.input_note {
        ui.label(RichText::new(note).color(role("Warning")));
    }
    if report.disabled_tracks != 0 {
        ui.label(
            RichText::new(format!(
                "Skipped {} armed tracks with switched-off inputs.",
                report.disabled_tracks,
            ))
            .color(role("Warning")),
        );
    }
    if report.unavailable_tracks != 0 {
        ui.label(
            RichText::new(format!(
                "Skipped {} armed tracks unavailable on this device.",
                report.unavailable_tracks
            ))
            .color(role("Warning")),
        );
    }
    if report.skipped_audio_tracks != 0 {
        ui.label(secondary(format!(
            "The primary input skipped {} armed audio tracks.",
            report.skipped_audio_tracks
        )));
    }
    if let Some(note) = &report.monitor_note {
        ui.label(RichText::new(note).color(role("Warning")));
    } else if live {
        ui.label(secondary(loc("Input monitoring is active.")));
    }
    if report.monitor_dropped > 0 {
        ui.label(secondary(format!(
            "Monitor missed {} frames.",
            report.monitor_dropped
        )));
    }
}

fn draw_channels(
    ui: &mut Ui,
    (track, index): (TrackId, usize),
    data: &serde_json::Value,
    workspace: &Workspace,
    layout: Option<InputLayout<'_>>,
    language: Language,
    actions: &mut Vec<Action>,
) -> (Option<AudioSource>, Option<&'static str>) {
    use ndms_engine::NodeId;
    use ndms_session::RecordInput;

    let tracks = &workspace.song.tracks;
    let pick = capture::audio_source(
        data,
        index,
        workspace.session.document().manifest()["tracks"]
            .as_array()
            .map_or(0, Vec::len),
    );
    let current = pick.ok();
    let mut selected = current;
    let caption = match selected {
        Some(AudioSource::Physical(first, width)) => layout.map_or_else(
            || physical_label(first, width),
            |layout| layout.track_caption(first, width, language),
        ),
        Some(AudioSource::Bus(NodeId::Master)) => "Master output".into(),
        Some(AudioSource::Bus(NodeId::Track(source))) => tracks
            .iter()
            .find(|track| track.number == source + 1)
            .map_or_else(|| "Unavailable track".into(), |track| track.title.clone()),
        None => "Invalid input".into(),
    };
    egui::ComboBox::from_id_salt("record_track_channels")
        .selected_text(caption)
        .show_ui(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(220.0)
                .show(ui, |ui| {
                    if let Some(layout) = layout {
                        if let Some(AudioSource::Physical(first, width)) = current
                            && !layout.is_standard_choice(first, width)
                        {
                            ui.add_enabled(
                                false,
                                egui::Button::selectable(
                                    true,
                                    layout.track_caption(first, width, language),
                                ),
                            );
                        }
                        for (first, width) in layout.choices() {
                            ui.selectable_value(
                                &mut selected,
                                Some(AudioSource::Physical(first, width)),
                                layout.label(first, width),
                            );
                        }
                    } else {
                        let physical = matches!(current, Some(AudioSource::Physical(..)));
                        if ui
                            .selectable_label(physical, loc("Hardware channels"))
                            .clicked()
                            && !physical
                        {
                            actions.push(Action::Commands(vec![Command::SetTrackRecordInput {
                                track,
                                input: RecordInput::SavedHardware,
                            }]));
                        }
                        ui.label(secondary(loc(
                            "Select a device to choose physical channels.",
                        )));
                    }
                    ui.separator();
                    ui.selectable_value(
                        &mut selected,
                        Some(AudioSource::Bus(NodeId::Master)),
                        loc("Master output"),
                    )
                    .on_hover_text(loc(
                        "Capture Master after its fader, before device monitoring.",
                    ));
                    for source in tracks.iter().filter(|source| source.id != track) {
                        ui.selectable_value(
                            &mut selected,
                            Some(AudioSource::Bus(NodeId::Track(source.number - 1))),
                            &source.title,
                        )
                        .on_hover_text(loc("Capture this track after its fader."));
                    }
                });
        });
    if selected != current {
        let input = match selected {
            Some(AudioSource::Physical(first, width)) => first
                .checked_add(1)
                .map(|first| RecordInput::Hardware { first, width }),
            Some(AudioSource::Bus(NodeId::Master)) => Some(RecordInput::Master),
            Some(AudioSource::Bus(NodeId::Track(index))) => workspace
                .session
                .track_id(index)
                .map(|track| RecordInput::Track { track }),
            None => None,
        };
        if let Some(input) = input {
            actions.push(Action::Commands(vec![Command::SetTrackRecordInput {
                track,
                input,
            }]));
        }
    }
    let issue = match (pick, layout) {
        (Err(error), _) => Some(error),
        (Ok(AudioSource::Physical(first, width)), Some(layout))
            if layout.enabled(first, width) && !layout.device_allows(first, width) =>
        {
            Some("An armed audio track needs an available channel on the selected device.")
        }
        _ => None,
    };
    if let Some(issue) = issue {
        ui.label(RichText::new(issue).color(role("Danger")));
    }
    (current, issue)
}

fn draw_saved_takes(
    ui: &mut Ui,
    track: TrackId,
    data: &serde_json::Value,
    actions: &mut Vec<Action>,
) {
    let (Some(takes), Some(clips)) = (data["takes"].as_array(), data["audioClips"].as_array())
    else {
        return;
    };
    for clip in clips {
        let Some(active) = clip["takeId"].as_i64() else {
            continue;
        };
        let Some(group) = takes
            .iter()
            .find(|take| take["id"].as_i64() == Some(active))
            .and_then(|take| take["group"].as_i64())
        else {
            continue;
        };
        egui::ComboBox::from_id_salt(("saved_take", group, active))
            .selected_text(format!(
                "Group {group} · Take {}",
                takes
                    .iter()
                    .find(|take| take["id"].as_i64() == Some(active))
                    .and_then(|take| take["number"].as_i64())
                    .unwrap_or(active)
            ))
            .show_ui(ui, |ui| {
                for take in takes
                    .iter()
                    .filter(|take| take["group"].as_i64() == Some(group))
                {
                    let Some(id) = take["id"].as_i64().and_then(|id| i32::try_from(id).ok()) else {
                        continue;
                    };
                    let number = take["number"].as_i64().unwrap_or(i64::from(id));
                    if ui
                        .selectable_label(i64::from(id) == active, format!("Take {number}"))
                        .clicked()
                        && i64::from(id) != active
                    {
                        actions.push(Action::Commands(vec![Command::SelectAudioTake {
                            track,
                            take_id: id,
                        }]));
                    }
                }
            });
    }
}

#[test]
fn asio_input_selection_expires_with_the_active_connection() {
    let mut recording = RecordingState::default();
    let mut config = ndms_io::InputConfig {
        device_id: "asio:test:1".into(),
        device_name: "Synthetic ASIO input".into(),
        sample_rate: 48_000,
        channels: 4,
        buffer_frames: Some(128),
        latency_frames: Some(64),
    };
    let active_channels = &[false, false, true, true];
    let active = || AsioInput {
        config: &config,
        active_channels,
        names: &[],
    };
    recording.sync_asio_input(Some(active()));
    assert!(recording.settings.audio_device.is_none());
    recording.settings.audio_device = Some(config.device_id.clone());
    recording.sync_asio_input(Some(active()));
    assert_eq!(
        recording.settings.audio_device.as_deref(),
        Some("asio:test:1")
    );
    config.device_id = "asio:test:2".into();
    recording.sync_asio_input(Some(AsioInput {
        config: &config,
        active_channels,
        names: &[],
    }));
    assert!(recording.settings.audio_device.is_none());
    recording.settings.audio_device = Some(config.device_id);
    recording.sync_asio_input(None);
    assert!(recording.settings.audio_device.is_none());
    recording.settings.audio_device = Some("cpal:test".into());
    recording.sync_asio_input(None);
    assert_eq!(
        recording.settings.audio_device.as_deref(),
        Some("cpal:test")
    );
    assert!(!recording.busy());
}

#[test]
fn recording_layout_preserves_physical_channel_numbers_with_missing_asio_lanes() {
    let layout = InputLayout {
        channels: 5,
        active: Some(&[false, true, true, false, true]),
        names: &[],
        setup: None,
    };
    assert!(!layout.allows(0, 1));
    assert!(layout.allows(1, 2));
    assert!(!layout.allows(2, 2));
    assert!(layout.allows(4, 1));
    assert!(!layout.allows(4, 2));
}

#[test]
fn connecting_an_output_during_capture_authorization_is_blocked() {
    let ctx = Context::default();
    let mut app = Desktop::empty(None, Vec::new());
    let workspace = Workspace::new(ProjectDocument::new(), &ctx, false);
    let (_authorization, receiver) = mpsc::channel();
    app.recording.phase = Phase::Authorizing(receiver, workspace.session.stamp(), Intent::Existing);
    app.workspace = Some(workspace);
    app.dispatch(
        Action::Connect(
            ndms_io::OutputSettings {
                sample_rate: Some(0),
                ..Default::default()
            }
            .into(),
        ),
        &ctx,
    );
    let notice = app.notice.expect("an audio output warning");
    assert_eq!(
        notice.message,
        "Finish recording before changing the audio output."
    );
    assert!(!notice.error);
    assert!(app.recording.capturing());
}

#[cfg(target_os = "macos")]
#[test]
fn master_revoke_during_recording_is_reported_and_can_be_retried() {
    let ctx = Context::default();
    let mut app = Desktop::empty(None, Vec::new());
    let plugin = ndms_session::PluginId::AppleLowPass;
    let document = ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,"master":{"devices":[{"builtinKind":-1,"pluginId":plugin}]}
        }))
        .unwrap();
    let workspace = Workspace::new(document, &ctx, false);
    let stamp = workspace.session.stamp();
    app.playback
        .set_master_hosted(&workspace.session, stamp, 0, plugin, Some(None), true)
        .unwrap();
    app.workspace = Some(workspace);
    let (_authorization, receiver) = mpsc::channel();
    app.recording.phase = Phase::Authorizing(receiver, stamp, Intent::Existing);

    let revoke = || Action::MasterHostedApproval {
        stamp,
        slot: 0,
        plugin,
        enabled: false,
    };
    let approved = |app: &Desktop| {
        app.playback
            .hosted_plan(&app.workspace.as_ref().unwrap().session)
            .unwrap()
            .is_active()
    };
    app.dispatch(revoke(), &ctx);
    assert!(app.recording.capturing());
    assert!(approved(&app));
    assert_eq!(
        app.notice.as_ref().unwrap().message,
        "Finish recording before changing master plug-in approval."
    );

    app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
    assert!(!app.recording.busy());
    app.dispatch(revoke(), &ctx);
    assert!(!approved(&app));
}

#[test]
fn f2269_recording_refresh_updates_selected_sources_without_forgetting_choices() {
    let mut app = Desktop::empty(None, Vec::new());
    app.settings.current.language = crate::settings::Language::English;
    for id in (2..=17).chain([1]) {
        app.settings.current.set_performance_midi_input(id, true);
    }
    let inventory = |ids: &[i32]| ndms_io::MidiInventory {
        backend: Some("synthetic"),
        inputs: ids
            .iter()
            .map(|&id| ndms_io::MidiPortInfo {
                id,
                name: format!("Keyboard {id}"),
            })
            .collect(),
        outputs: Vec::new(),
        error: None,
    };
    app.settings.set_midi_inventory(Ok(inventory(&[2, 17])));
    let selected: Vec<_> = (2..=17).chain([1]).collect();
    assert_eq!(
        app.settings.selected_midi_sources(),
        selected
            .iter()
            .map(|&id| (id, id == 2 || id == 17))
            .collect::<Vec<_>>()
    );

    app.refresh_recording_devices(
        Err("Synthetic audio enumeration failure".into()),
        Ok(inventory(&[1, 3, 3, 17])),
    );
    assert_eq!(
        app.settings.selected_midi_sources(),
        selected
            .iter()
            .map(|&id| (id, id == 17 || id == 1))
            .collect::<Vec<_>>()
    );
    let take = app.recording.input_settings(&app.settings.current);
    assert_eq!(take.midi_ports, [17, 1]);
    assert_eq!(
        app.settings
            .current
            .selected_midi_ports()
            .collect::<Vec<_>>(),
        (2..=17).chain([1]).collect::<Vec<_>>()
    );
    assert_eq!(app.settings.midi_input_label(1), "Keyboard 1");
    assert_eq!(
        app.settings.midi_input_label(2),
        "Unavailable MIDI input (2)"
    );

    app.settings.set_midi_inventory(Ok(inventory(&[1, 2, 3])));
    assert_eq!(
        app.settings.selected_midi_sources(),
        selected.iter().map(|&id| (id, id <= 3)).collect::<Vec<_>>()
    );
}

#[test]
fn f2269_recording_lists_physical_midi_alongside_gamepad_and_opens_shared_settings() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.settings.current.language = crate::settings::Language::English;
    app.settings.current.set_performance_midi_input(42, true);
    app.settings.current.gamepad_enabled = true;
    app.settings.set_midi_inventory(Ok(ndms_io::MidiInventory {
        backend: Some("synthetic"),
        inputs: vec![ndms_io::MidiPortInfo {
            id: 42,
            name: "Test keyboard".into(),
        }],
        outputs: Vec::new(),
        error: None,
    }));
    let frame = |app: &mut Desktop, events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.recording
                        .draw_devices(ui, None, &app.settings, &mut actions);
                });
                for action in actions {
                    app.dispatch(action, ctx);
                }
                app.settings.show(ctx, true, &[], &[], None, |_, _, _| ());
            },
        )
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
    };
    let nodes = frame(&mut app, vec![]);
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Test keyboard"))
    );
    assert_eq!(
        nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Gamepad input enabled")),
        cfg!(target_os = "macos")
    );
    let (target, _) = nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Choose MIDI inputs in Settings…"))
        .expect("Recording must link to the shared MIDI selector");
    let nodes = frame(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target: *target,
                data: None,
            },
        )],
    );
    assert!(app.settings.is_open());
    assert!(nodes.iter().any(|(_, node)| {
        node.role() == egui::accesskit::Role::Switch
            && node.label() == Some("Test keyboard · Waiting for connection")
            && node.toggled() == Some(egui::accesskit::Toggled::True)
    }));
}

#[cfg(test)]
mod hardware_tests;
#[cfg(test)]
mod input_rate_tests;
