// SPDX-License-Identifier: AGPL-3.0-only
// Mapped plug-in moves follow Nota's ControlApplier.cs and MidiLearnService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Moves of plug-ins that play, from MIDI Learn and from an open editor.
//!
//! A move reaches the playing plug-in at once. After a pause, the open editor or an isolated host
//! gives the new settings to the project, because the playing plug-in also carries automation.
//! While automation records, the move goes to the parameter's lane instead.

use ndms_plugins::ParameterTouches;

use super::follow::{CapturedReply, Heard, Turn, heard};
use super::*;
use crate::playback::{Playback, PlayingDevice};

/// `ControlApplier.MixPause`. One movement is one undo step.
const PAUSE: Duration = Duration::from_secs(1);
/// A plug-in can forget to report the end of a gesture.
const HELD_STILL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Live {
    playing: Vec<Playing>,
    moves: Vec<Moves>,
    /// Undo was chosen before the last movement became an edit.
    undo: bool,
    /// Automation records now.
    writing: bool,
    recorded: Vec<Command>,
    /// Moves of a hand, which stop writing when it lets go.
    touched: Vec<(Command, bool)>,
}

struct Playing {
    target: Target,
    info: Arc<PluginInfo>,
    touches: ParameterTouches,
    /// Moves that keep automation away until the graph follows their edit.
    held: BTreeMap<u32, f32>,
    /// Moves that automation recording owns until the graph plays their lane.
    recording: BTreeMap<u32, Recorded>,
    /// Values from before a recorded lane existed. They return when Undo removes the lane.
    unautomated: BTreeMap<u32, Unautomated>,
    readings: HashMap<u32, Option<ParameterReading>>,
}

struct Recorded {
    value: f32,
    new_lane: bool,
}

struct Unautomated {
    value: f32,
    automated: bool,
}

/// Values that play already and still have to reach the project.
struct Moves {
    target: Target,
    values: BTreeMap<u32, f32>,
    /// The values that take over from automation.
    by_hand: BTreeSet<u32>,
    settings: Settings,
    last: Instant,
    job: Option<Job>,
}

/// Settings of an open editor that its parameters may not show.
#[derive(Clone, Copy, Default, PartialEq, PartialOrd)]
enum Settings {
    #[default]
    Unchanged,
    /// The window closed. Look at them once.
    Check,
    /// The plug-in reported a change.
    Changed,
}

struct Job {
    values: BTreeMap<u32, f32>,
    settings: Settings,
    cancel: Arc<OpenCancellation>,
    result: Receiver<Result<Kept, String>>,
}

/// New settings for the project.
struct Kept {
    bytes: Vec<u8>,
    snapshot: Option<Snapshot>,
    /// They differ from the project's settings.
    changed: bool,
    /// The playing plug-in cannot reach them through its parameters.
    reload: bool,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.cancel_preparation();
    }
}

/// Settings from one finished movement, ready to become one project edit.
pub(super) struct LiveSettings {
    device: hosted::Device,
    pub(super) edit: Option<DeviceEditorEdit>,
    values: BTreeMap<u32, f32>,
    snapshot: Option<Snapshot>,
    reload: bool,
}

impl Playing {
    fn surface(&self) -> hosted::Surface<'_> {
        hosted::Surface {
            device: self.target.midi_device(),
            info: &self.info,
            readings: &self.readings,
        }
    }

    fn hold(&mut self, parameter: u32, value: f32) {
        self.touch(parameter, value);
        self.held.insert(parameter, value);
    }

    fn touch(&mut self, parameter: u32, value: f32) {
        self.touches.hold(parameter, value);
        self.readings
            .insert(parameter, Some(ParameterReading { value, text: None }));
    }

    fn put_back(&mut self, parameter: u32) {
        self.touches.restore(parameter);
        self.readings.remove(&parameter);
    }

    /// The normalized value that the current move replaced, once the plug-in has reported it.
    fn before(&self, parameter: u32) -> Option<f64> {
        hosted::normalized(
            self.touches.original(parameter)?,
            self.info
                .parameters
                .iter()
                .find(|row| row.id == parameter)?,
        )
    }
}

impl Moves {
    fn unsaved(&self) -> bool {
        !self.values.is_empty()
            || self.settings == Settings::Changed
            || (self.job.as_ref()).is_some_and(|job| job.settings == Settings::Changed)
    }
}

impl Live {
    pub(super) fn moved(&self, device: DeviceId) -> bool {
        (self.moves.iter()).any(|moves| moves.target.device == device && moves.unsaved())
    }

    /// Whether the project still waits for something from this device, or has to look at it.
    pub(super) fn follows(&self, device: DeviceId) -> bool {
        self.moves.iter().any(|moves| moves.target.device == device)
    }

    fn moves_of(&mut self, target: &Target, now: Instant) -> &mut Moves {
        let device = target.device;
        let index = (self.moves.iter()).position(|moves| moves.target.device == device);
        let index = index.unwrap_or_else(|| {
            self.moves.push(Moves {
                target: target.clone(),
                values: BTreeMap::new(),
                by_hand: BTreeSet::new(),
                settings: Settings::Unchanged,
                last: now,
                job: None,
            });
            self.moves.len() - 1
        });
        &mut self.moves[index]
    }

    /// Play a value now and keep it for the project. A lane only yields to a hand.
    pub(super) fn keep_move(
        &mut self,
        session: &ProjectSession,
        target: &Target,
        (parameter, value): (u32, f32),
        by_hand: bool,
        now: Instant,
    ) {
        if let Some(playing) = self.playing_mut(target.device) {
            if by_hand
                || !session.hosted_parameter_automated(target.device, target.plugin, parameter)
            {
                playing.hold(parameter, value);
            } else {
                playing.touches.keep(parameter, value);
            }
        }
        let moves = self.moves_of(target, now);
        moves.last = now;
        moves.values.insert(parameter, value);
        if by_hand {
            moves.by_hand.insert(parameter);
        }
    }

    /// The open editor may hold settings that no parameter shows. A plug-in reported them, or its
    /// window closed.
    pub(super) fn settings_changed(&mut self, target: &Target, reported: bool) {
        let settings = if reported {
            Settings::Changed
        } else {
            Settings::Check
        };
        let moves = self.moves_of(target, Instant::now());
        if moves.settings < settings {
            moves.settings = settings;
        }
    }

    /// Give a move by hand to automation recording. Returns false when it stays an ordinary move.
    pub(super) fn record_turn(
        &mut self,
        session: &ProjectSession,
        target: &Target,
        turn: &Turn,
    ) -> bool {
        let device = target.midi_device();
        let normalized = self.playing_mut(device.id).and_then(|playing| {
            let mut rows = playing.info.parameters.iter();
            hosted::normalized(turn.value, rows.find(|row| row.id == turn.parameter)?)
        });
        let Some(command) = normalized.and_then(|normalized| {
            self.record(session, device, (turn.parameter, turn.value), normalized)
        }) else {
            return false;
        };
        self.touched.push((command, turn.released));
        true
    }

    fn record(
        &mut self,
        session: &ProjectSession,
        device: hosted::Device,
        (parameter, value): (u32, f32),
        normalized: f64,
    ) -> Option<Command> {
        if !self.writing {
            return None;
        }
        let playing = self.playing_mut(device.id)?;
        let command = Command::RecordHostedParameter {
            device: device.id,
            plugin: device.plugin,
            parameter,
            value: normalized,
            before: playing.before(parameter),
        };
        session.recordable_parameter(&command)?;
        playing.touch(parameter, value);
        playing.held.remove(&parameter);
        playing
            .recording
            .entry(parameter)
            .or_insert(Recorded {
                value,
                new_lane: !session.hosted_parameter_automated(device.id, device.plugin, parameter),
            })
            .value = value;
        // The lane records this movement from here, so its unsaved start is not an edit of its own.
        if let Some(index) = (self.moves.iter()).position(|moves| moves.target.device == device.id)
        {
            let moves = &mut self.moves[index];
            moves.by_hand.remove(&parameter);
            if moves.values.remove(&parameter).is_some() {
                moves.job = None;
                if !moves.unsaved() {
                    self.moves.swap_remove(index);
                }
            }
        }
        Some(command)
    }

    /// Play the values that a movement replaced.
    fn put_back(&mut self, moves: &Moves) {
        if let Some(playing) = self.playing_mut(moves.target.device) {
            for parameter in moves.values.keys() {
                playing.put_back(*parameter);
                playing.held.remove(parameter);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn target_of(&self, plugin: PluginId) -> Option<Target> {
        let mut playing = self.playing.iter();
        playing
            .find(|playing| playing.target.plugin == plugin)
            .map(|playing| playing.target.clone())
    }

    fn playing_mut(&mut self, device: DeviceId) -> Option<&mut Playing> {
        self.playing
            .iter_mut()
            .find(|playing| playing.target.device == device)
    }
}

impl crate::devices_editor::DeviceEditor {
    /// Follow the plug-ins that play now, and forget moves whose approval or settings changed.
    pub(crate) fn sync_playing_plugins(
        &mut self,
        session: Option<&ProjectSession>,
        playback: &Playback,
    ) {
        let plugins = &mut self.plugins;
        let Some(session) = session else {
            plugins.live = Live::default();
            return;
        };
        let approvals: HashMap<_, _> = playback.all_hosted_approvals(session).collect();
        let current = |target: &Target| {
            target.matches(session, &plugins.binaries, &plugins.rack_approved)
                && approvals
                    .get(&(target.generation, target.device, target.plugin))
                    .is_some_and(|binary| same_binary(binary.as_ref(), target.binary.as_ref()))
        };
        // An open editor keeps its moves for the project, even when its plug-in does not play.
        let edited = |target: &Target| {
            (plugins.editor.iter().chain(&plugins.behind))
                .any(|editor| editor.target.device == target.device)
                && target.matches(session, &plugins.binaries, &plugins.rack_approved)
        };
        let live = &mut plugins.live;
        let (moves, dropped): (Vec<_>, Vec<_>) = std::mem::take(&mut live.moves)
            .into_iter()
            .partition(|moves| current(&moves.target) || edited(&moves.target));
        live.moves = moves;
        for moves in dropped {
            live.put_back(&moves);
        }
        let mut previous = std::mem::take(&mut live.playing);
        for PlayingDevice {
            device,
            state,
            binary,
            info,
            touches,
        } in playback.playing_devices(session)
        {
            let target = Target {
                track: device.track,
                device: device.id,
                generation: device.generation,
                saved: state,
                plugin: device.plugin,
                binary,
            };
            if !current(&target) {
                continue;
            }
            if let Some(index) = previous.iter().position(|playing| {
                playing.target.device == target.device && playing.touches.same_device(&touches)
            }) {
                let mut playing = previous.swap_remove(index);
                playing.target = target;
                live.playing.push(playing);
                continue;
            }
            let mut playing = Playing {
                target,
                info,
                touches,
                held: BTreeMap::new(),
                recording: BTreeMap::new(),
                unautomated: BTreeMap::new(),
                readings: HashMap::new(),
            };
            // This worker started from the saved settings, which do not have these moves yet.
            let pending = live
                .moves
                .iter()
                .find(|moves| moves.target.device == playing.target.device);
            for (&parameter, &value) in pending.iter().flat_map(|moves| &moves.values) {
                playing.hold(parameter, value);
            }
            live.playing.push(playing);
        }
    }

    /// Every plug-in a mapped control can reach. An open editor answers for its own device, and a
    /// rack answers for the plug-ins inside it through its macros.
    pub(crate) fn hosted_midi_surfaces(
        &self,
        session: &ProjectSession,
    ) -> Option<hosted::Surfaces<'_>> {
        hosted::Surfaces::new(
            (self.plugins.editors())
                .filter_map(|editor| self.editor_surface(session, editor))
                .chain(
                    self.plugins
                        .live
                        .playing
                        .iter()
                        .filter(|playing| {
                            matches!(playing.target.saved, SavedState::Insert(_))
                                && !self.plugins.editing(playing.target.device)
                        })
                        .map(Playing::surface),
                ),
        )
    }

    /// Play a move of a mapped control and keep it. An open editor takes the same value.
    pub(super) fn move_playing(
        &mut self,
        session: &ProjectSession,
        edit: &hosted::Edit,
        now: Instant,
    ) {
        let plugins = &mut self.plugins;
        let device = edit.address.device;
        if plugins.opening(device.id) {
            return;
        }
        let (target, moved) = if let Some(playing) = plugins.live.playing_mut(device.id) {
            (playing.target.clone(), playing.surface().value(edit))
        } else if let Some(editor) = plugins.editor_of(device.id) {
            let surface = editor.parameters.midi_surface(device);
            (
                editor.target.clone(),
                surface.and_then(|surface| surface.value(edit)),
            )
        } else {
            return;
        };
        if let Some(moved) = moved {
            plugins.live.keep_move(session, &target, moved, true, now);
        }
    }

    pub(crate) fn follow_automation_recording(&mut self, writing: bool) {
        self.plugins.live.writing = writing;
    }

    pub(crate) fn take_recorded_moves(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.plugins.live.recorded)
    }

    /// Moves of a hand for automation, and whether it let go.
    pub(crate) fn take_touched_moves(&mut self) -> Vec<(Command, bool)> {
        std::mem::take(&mut self.plugins.live.touched)
    }

    /// Give a move of a mapped control to automation recording. Returns false when it stays an
    /// ordinary move.
    pub(super) fn record_playing(&mut self, session: &ProjectSession, edit: &hosted::Edit) -> bool {
        let live = &mut self.plugins.live;
        let device = edit.address.device;
        let Some(moved) =
            (live.playing_mut(device.id)).and_then(|playing| playing.surface().value(edit))
        else {
            return false;
        };
        let Some(command) = live.record(session, device, moved, edit.normalized) else {
            return false;
        };
        live.recorded.push(command);
        if let Some(editor) = self.plugins.editor_of(device.id) {
            editor.record(moved);
        }
        true
    }

    /// Report values that the plug-ins read after a recorded move started.
    pub(crate) fn recorded_move_origin(&self, device: DeviceId, parameter: u32) -> Option<f64> {
        self.plugins
            .live
            .playing
            .iter()
            .find(|playing| playing.target.device == device)?
            .before(parameter)
    }

    /// The graph follows the project. Hand finished recordings to their lanes.
    fn release_recorded_moves(
        &mut self,
        session: &ProjectSession,
        writing: impl Fn(DeviceId, PluginId, u32) -> bool,
    ) {
        for playing in &mut self.plugins.live.playing {
            let (device, plugin) = (playing.target.device, playing.target.plugin);
            let finished: Vec<_> = playing
                .recording
                .extract_if(.., |&parameter, _| !writing(device, plugin, parameter))
                .collect();
            for (parameter, Recorded { value, new_lane }) in finished {
                if !session.hosted_parameter_automated(device, plugin, parameter) {
                    playing.put_back(parameter);
                    continue;
                }
                if new_lane && let Some(original) = playing.touches.original(parameter) {
                    playing.unautomated.entry(parameter).or_insert(Unautomated {
                        value: original,
                        automated: true,
                    });
                }
                playing.touches.keep(parameter, value);
            }
            for (&parameter, before) in &mut playing.unautomated {
                let automated = session.hosted_parameter_automated(device, plugin, parameter);
                if before.automated && !automated {
                    playing.touches.keep(parameter, before.value);
                    playing.readings.remove(&parameter);
                }
                before.automated = automated;
            }
        }
    }

    pub(crate) fn has_live_moves(&self) -> bool {
        self.plugins.live.moves.iter().any(Moves::unsaved)
    }

    fn follows_live_moves(&self) -> bool {
        !self.plugins.live.moves.is_empty()
    }

    pub(crate) fn undo_live_moves(&mut self) {
        self.plugins.live.undo = true;
    }

    /// Prepare the settings of finished movements. `flush` does not wait for the pause.
    pub(super) fn poll_live_moves(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        flush: bool,
    ) -> Option<Result<LiveSettings, String>> {
        let plugins = &mut self.plugins;
        let opening = (plugins.pending_open.as_ref()).map(|(target, _)| target.device);
        let mut moves = std::mem::take(&mut plugins.live.moves);
        // Only an editor can tell more than the moved values.
        moves.retain(|moves| {
            moves.job.is_some()
                || !moves.values.is_empty()
                || plugins.editor_of(moves.target.device).is_some()
        });
        plugins.live.moves = moves;
        for index in 0..plugins.live.moves.len() {
            let moves = &plugins.live.moves[index];
            let device = moves.target.device;
            let Some(job) = &moves.job else {
                let held = moves.last.elapsed();
                let playing = (plugins.live.playing.iter()).any(|p| p.target.device == device);
                let editor = editors::find(&mut plugins.editor, &mut plugins.behind, device)
                    .filter(|editor| editor.phase != Phase::CaptureFailed);
                let pause = if editor.as_ref().is_some_and(|editor| editor.held()) {
                    HELD_STILL
                } else {
                    PAUSE
                };
                let wait = pause.saturating_sub(held);
                let now = flush
                    || opening == Some(device)
                    || editor.as_ref().is_some_and(|editor| editor.unloading());
                if !now && !wait.is_zero() {
                    ctx.request_repaint_after(wait);
                    continue;
                }
                let source = match editor {
                    None => Source::Saved,
                    Some(editor) => {
                        let Some(reply) = editor.capture_settings() else {
                            ctx.request_repaint_after(Duration::from_millis(10));
                            continue;
                        };
                        Source::Editor {
                            reply,
                            recorded: editor.recorded().clone(),
                            playing,
                        }
                    }
                };
                let moves = &mut plugins.live.moves[index];
                moves.job = Some(Job::start(ctx, session, moves, source));
                moves.settings = Settings::Unchanged;
                continue;
            };
            let result = match job.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => Err("The plug-in worker stopped.".into()),
            };
            return Some(match result {
                Ok(kept) => Ok(plugins.live_settings(session, index, kept)),
                Err(error) => {
                    self.discard_live_moves(session, device);
                    Err(error)
                }
            });
        }
        None
    }

    fn discard_live_moves(&mut self, session: &ProjectSession, device: DeviceId) {
        let live = &mut self.plugins.live;
        let Some(index) = live
            .moves
            .iter()
            .position(|moves| moves.target.device == device)
        else {
            return;
        };
        let moves = live.moves.swap_remove(index);
        live.put_back(&moves);
        self.plugins.discard_editor_changes(session, device);
    }

    /// The project has these settings now. Later moves of the same device stay pending. With
    /// `last`, only later moves by hand do, since a plug-in can keep moving its own parameters.
    /// Returns the state before and after the edit.
    fn finish_live_moves(
        &mut self,
        session: &ProjectSession,
        settings: &LiveSettings,
        last: bool,
    ) -> Option<[SavedState; 2]> {
        let device = settings.device.id;
        let plugins = &mut self.plugins;
        let index = plugins
            .live
            .moves
            .iter()
            .position(|moves| moves.target.device == device)?;
        let moves = &mut plugins.live.moves[index];
        let next = moves.target.current_state(session)?;
        let previous = std::mem::replace(&mut moves.target.saved, next.clone());
        let by_hand = &moves.by_hand;
        moves.values.retain(|parameter, value| {
            settings.values.get(parameter) != Some(&*value)
                && (!last || by_hand.contains(parameter))
        });
        let values = &moves.values;
        moves
            .by_hand
            .retain(|parameter| values.contains_key(parameter));
        if moves.values.is_empty() && (last || moves.settings == Settings::Unchanged) {
            plugins.live.moves.swap_remove(index);
        }
        if let Some(editor) = plugins.editor_of(device) {
            editor.kept(next.clone(), settings.snapshot.clone(), &settings.values);
        }
        if let Some((target, _)) = &mut plugins.pending_open
            && target.device == device
            && target.saved == previous
        {
            target.saved = next.clone();
        }
        Some([previous, next])
    }

    /// Automation can move the saved parameters again once the graph follows the edit.
    fn release_saved_moves(&mut self) {
        let live = &mut self.plugins.live;
        for playing in &mut live.playing {
            let pending = live
                .moves
                .iter()
                .find(|moves| moves.target.device == playing.target.device);
            playing.held.retain(|parameter, value| {
                let waiting = pending.is_some_and(|moves| moves.values.contains_key(parameter));
                if !waiting {
                    playing.touches.keep(*parameter, *value);
                    if let Some(before) = playing.unautomated.get_mut(parameter) {
                        before.value = *value;
                    }
                }
                waiting
            });
        }
    }
}

impl crate::Desktop {
    pub(crate) fn tick_live_plugin_moves(&mut self, ctx: &Context) {
        let session = self.workspace.as_ref().map(|workspace| &workspace.session);
        self.device_editor
            .sync_playing_plugins(session, &self.playback);
        self.parameter_recording
            .fill_hosted_origins(|device, parameter| {
                self.device_editor.recorded_move_origin(device, parameter)
            });
        if let Some(session) = session.filter(|session| self.playback.studio_ready(session)) {
            self.device_editor.release_saved_moves();
            if !self.recording.busy() {
                let stamp = session.stamp();
                self.device_editor
                    .release_recorded_moves(session, |device, plugin, parameter| {
                        self.parameter_recording.owns(
                            stamp,
                            ndms_session::AutomationTarget::HostedDevice {
                                device,
                                plugin,
                                parameter,
                            },
                        )
                    });
            }
        }
        if !self.device_editor.has_live_moves() {
            self.device_editor.plugins.live.undo = false;
        }
        if !self.device_editor.follows_live_moves() {
            return;
        }
        let flush = self.pending_project_save.is_some() || self.device_editor.plugins.live.undo;
        if self.recording.busy()
            || self.parameter_recording_pending()
            || self.strata_busy()
            || self.freeze.is_some()
        {
            return;
        }
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let result = match self
            .device_editor
            .poll_live_moves(ctx, &workspace.session, flush)
        {
            None => return,
            Some(Ok(settings)) => self.commit_live_move(ctx, &settings, flush),
            Some(Err(error)) => Err(error),
        };
        if let Err(error) = result {
            match self.pending_project_save.take() {
                Some(save) => {
                    self.complete_project_save(ctx, save, Err(error));
                }
                None => self.error("Could not keep the plug-in control move", error),
            }
        } else if !self.device_editor.has_live_moves()
            && std::mem::take(&mut self.device_editor.plugins.live.undo)
        {
            self.dispatch(crate::Action::Undo, ctx);
        }
    }

    fn commit_live_move(
        &mut self,
        ctx: &Context,
        settings: &LiveSettings,
        last: bool,
    ) -> Result<(), String> {
        let routing = (settings.reload && self.playback.has_graph())
            .then(|| crate::playback::RoutingEdit::before(self.current_session()));
        let session = &mut self.workspace.as_mut().expect("polled moves").session;
        let before = (session.stamp(), session.automation_override_count());
        if let Some(edit) = &settings.edit
            && let Err(error) = edit.apply(session)
        {
            self.device_editor
                .discard_live_moves(session, settings.device.id);
            return Err(error.to_string());
        }
        let after = (session.stamp(), session.automation_override_count());
        if let Some([previous, saved]) = self
            .device_editor
            .finish_live_moves(session, settings, last)
            && !settings.reload
        {
            self.playback
                .adopt_saved_state(settings.device, &previous, &saved);
        }
        if before.0 != after.0 {
            let change = if settings.reload {
                Self::classify_edit(routing, session, self.playback.playing, false)
            } else if before.1 == after.1 {
                crate::playback::GraphChange::PreserveRender
            } else {
                crate::playback::GraphChange::Routing
            };
            self.revision_changed_for_graph(ctx, change);
        }
        Ok(())
    }

    fn current_session(&self) -> &ProjectSession {
        &self.workspace.as_ref().expect("polled moves").session
    }
}

impl PluginInspector {
    fn editing(&self, device: DeviceId) -> bool {
        self.editor_on(device).is_some() || self.opening(device)
    }

    fn opening(&self, device: DeviceId) -> bool {
        (self.pending_open.as_ref()).is_some_and(|(target, _)| target.device == device)
    }

    /// Turn finished settings into the edit that the project still needs.
    fn live_settings(
        &mut self,
        session: &ProjectSession,
        index: usize,
        kept: Kept,
    ) -> LiveSettings {
        let moves = &mut self.live.moves[index];
        let device = moves.target.midi_device();
        let values = moves.job.take().expect("polled job").values.clone();
        let changed: Vec<_> = (values.keys().copied())
            .filter(|parameter| moves.by_hand.contains(parameter))
            .collect();
        let target = moves.target.clone();
        let mut snapshot = kept.snapshot;
        let picture = (snapshot.as_mut())
            .and_then(|snapshot| snapshot.picture.take())
            .filter(|_| {
                (self.editor_of(device.id)).is_some_and(|editor| {
                    editor.parameters.picture_consent.load(Ordering::Acquire) % 2 != 0
                })
            });
        // A lane yields to the hand even when the hand returns to the saved value.
        let needed = kept.changed
            || picture.is_some()
            || changed.iter().any(|&parameter| {
                session.hosted_parameter_automated(device.id, device.plugin, parameter)
            });
        LiveSettings {
            device,
            edit: needed.then(|| target.state_edit(kept.bytes, changed, picture)),
            values,
            snapshot: snapshot.filter(|_| needed),
            reload: kept.reload,
        }
    }
}

/// Where the new settings come from.
enum Source {
    /// The saved settings with the moved values.
    Saved,
    /// The open editor, which can also hold settings that no parameter shows.
    Editor {
        reply: Receiver<CapturedReply>,
        /// Values that automation recorded in this editor.
        recorded: BTreeMap<u32, f32>,
        playing: bool,
    },
}

impl Job {
    fn start(ctx: &Context, session: &ProjectSession, moves: &Moves, source: Source) -> Self {
        let cancel = Arc::new(OpenCancellation::default());
        let (tx, result) = mpsc::sync_channel(1);
        let run = {
            let ctx = ctx.clone();
            let doc = session.document().clone();
            let target = moves.target.clone();
            let values = moves.values.clone();
            let reported = moves.settings == Settings::Changed;
            let cancel = cancel.clone();
            move || {
                let _ = tx.send(match source {
                    Source::Saved => {
                        settings_with(&doc, &target, &values, &cancel).map(|bytes| Kept {
                            bytes,
                            snapshot: None,
                            changed: true,
                            reload: false,
                        })
                    }
                    Source::Editor {
                        reply,
                        mut recorded,
                        playing,
                    } => {
                        recorded.extend(&values);
                        editor_settings(
                            &reply,
                            (playing, reported, values.is_empty()),
                            |settings| compare(&doc, &target, &recorded, settings, &cancel),
                        )
                    }
                });
                ctx.request_repaint();
            }
        };
        // A failed spawn drops the sender, which the next poll reports.
        let _ = std::thread::Builder::new()
            .name("ndms-plugin-moves".into())
            .spawn(run);
        Self {
            values: moves.values.clone(),
            settings: moves.settings,
            cancel,
            result,
        }
    }
}

/// Decide whether the project needs the editor's settings, and whether the playing plug-in has to
/// load them.
fn editor_settings(
    reply: &Receiver<CapturedReply>,
    (playing, reported, unmoved): (bool, bool, bool),
    compare: impl FnOnce(&PluginState) -> Result<Heard, String>,
) -> Result<Kept, String> {
    let captured = (reply.recv()).map_err(|_| "The plug-in editor stopped.".to_owned())??;
    let mut changed = captured.changed;
    let mut reload = false;
    if changed && (playing || unmoved && !reported) {
        // Without an answer, loading the settings is the safe way to hear them.
        let heard = compare(&captured.snapshot.state).unwrap_or(Heard::No);
        if unmoved && !reported && heard != Heard::No {
            changed = false;
        }
        reload = playing && changed && (heard == Heard::No || reported && heard == Heard::Unknown);
    }
    Ok(Kept {
        bytes: captured.snapshot.state.as_bytes().to_vec(),
        snapshot: Some(captured.snapshot),
        changed,
        reload,
    })
}

fn compare(
    doc: &ProjectDocument,
    target: &Target,
    values: &BTreeMap<u32, f32>,
    settings: &PluginState,
    cancel: &OpenCancellation,
) -> Result<Heard, String> {
    let initial = target.initial_state(doc)?;
    let mut host = open_moved(target, cancel)?;
    let heard = heard(&mut host, initial.as_ref(), values, settings);
    let heard = heard.and_then(|heard| host.close().map(|()| heard));
    heard.map_err(|error| error.to_string())
}

fn open_moved(target: &Target, cancel: &OpenCancellation) -> Result<PluginHost, String> {
    PluginHost::open_cancellable(
        &editor_worker()?,
        target.plugin,
        target.binary.as_ref(),
        48_000,
        LOAD_WAIT,
        cancel,
    )
    .map_err(|error| error.to_string())
}

fn settings_with(
    doc: &ProjectDocument,
    target: &Target,
    values: &BTreeMap<u32, f32>,
    cancel: &OpenCancellation,
) -> Result<Vec<u8>, String> {
    let initial = target.initial_state(doc)?;
    let mut host = open_moved(target, cancel)?;
    let bytes = (|| {
        if let Some(state) = initial {
            host.restore_state(&state)?;
        }
        for (&parameter, &value) in values {
            host.set_parameter(parameter, value)?;
        }
        let state = host.save_state()?;
        host.close()?;
        Ok(state.as_bytes().to_vec())
    })()
    .map_err(|error: PluginError| error.to_string())?;
    if let Some(binary) = &target.binary {
        binary
            .validate_for_launch()
            .map_err(|error| error.to_string())?;
    }
    Ok(bytes)
}
