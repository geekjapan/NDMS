// SPDX-License-Identifier: AGPL-3.0-only
// Mapped plug-in moves follow Nota's ControlApplier.cs and MidiLearnService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! MIDI Learn moves for approved plug-ins that play while their editor is closed.
//!
//! A move reaches the playing plug-in at once. After a pause, an isolated host applies the moved
//! values to the saved settings, because the playing one also carries automation. While automation
//! records, the move goes to the parameter's lane instead.

use ndms_plugins::ParameterTouches;

use super::*;
use crate::playback::{Playback, PlayingDevice};

/// `ControlApplier.MixPause`. One movement is one undo step.
const PAUSE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Live {
    playing: Vec<Playing>,
    moves: Vec<Moves>,
    /// Undo was chosen before the last movement became an edit.
    undo: bool,
    /// Automation records now.
    writing: bool,
    recorded: Vec<Command>,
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
    last: Instant,
    job: Option<Job>,
}

struct Job {
    values: BTreeMap<u32, f32>,
    cancel: Arc<OpenCancellation>,
    result: Receiver<Result<Vec<u8>, String>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.cancel_preparation();
    }
}

/// Settings from one finished movement, ready to become one project edit.
struct LiveSettings {
    device: hosted::Device,
    edit: DeviceEditorEdit,
    values: BTreeMap<u32, f32>,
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

impl Live {
    pub(super) fn moved(&self, device: DeviceId) -> bool {
        self.moves.iter().any(|moves| moves.target.device == device)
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
        let approvals: HashMap<_, _> = playback.track_hosted_approvals(session).collect();
        let current = |target: &Target| {
            target.matches(session, &plugins.binaries, &plugins.rack_approved)
                && approvals
                    .get(&(target.generation, target.device, target.plugin))
                    .is_some_and(|binary| same_binary(binary.as_ref(), target.binary.as_ref()))
        };
        let live = &mut plugins.live;
        let (moves, dropped): (Vec<_>, Vec<_>) = std::mem::take(&mut live.moves)
            .into_iter()
            .partition(|moves| current(&moves.target));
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
                saved: SavedState::Insert(state),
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

    /// Every plug-in a mapped control can reach. An open editor keeps its device to itself.
    pub(crate) fn hosted_midi_surfaces(
        &self,
        session: &ProjectSession,
    ) -> Option<hosted::Surfaces<'_>> {
        hosted::Surfaces::new(
            self.hosted_midi_surface(session).into_iter().chain(
                self.plugins
                    .live
                    .playing
                    .iter()
                    .filter(|playing| !self.plugins.editing(playing.target.device))
                    .map(Playing::surface),
            ),
        )
    }

    pub(super) fn move_playing(&mut self, edit: &hosted::Edit, now: Instant) {
        if self.plugins.editing(edit.address.device.id) {
            return;
        }
        let live = &mut self.plugins.live;
        let Some(playing) = live.playing_mut(edit.address.device.id) else {
            return;
        };
        let Some((parameter, value)) = playing.surface().value(edit) else {
            return;
        };
        playing.hold(parameter, value);
        let target = playing.target.clone();
        match live
            .moves
            .iter_mut()
            .find(|moves| moves.target.device == target.device)
        {
            Some(moves) => {
                moves.values.insert(parameter, value);
                moves.last = now;
            }
            None => live.moves.push(Moves {
                target,
                values: BTreeMap::from([(parameter, value)]),
                last: now,
                job: None,
            }),
        }
    }

    pub(crate) fn follow_automation_recording(&mut self, writing: bool) {
        self.plugins.live.writing = writing;
    }

    pub(crate) fn take_recorded_moves(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.plugins.live.recorded)
    }

    /// Give a move to automation recording. Returns false when it stays an ordinary move.
    pub(super) fn record_playing(&mut self, session: &ProjectSession, edit: &hosted::Edit) -> bool {
        let live = &mut self.plugins.live;
        let device = edit.address.device;
        if !live.writing {
            return false;
        }
        let Some(playing) = live.playing_mut(device.id) else {
            return false;
        };
        let Some((parameter, value)) = playing.surface().value(edit) else {
            return false;
        };
        let command = Command::RecordHostedParameter {
            device: device.id,
            plugin: device.plugin,
            parameter,
            value: edit.normalized,
            before: playing.before(parameter),
        };
        if session.recordable_parameter(&command).is_none() {
            return false;
        }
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
        if let Some(index) = live
            .moves
            .iter()
            .position(|moves| moves.target.device == device.id)
            && live.moves[index].values.remove(&parameter).is_some()
        {
            live.moves[index].job = None;
            if live.moves[index].values.is_empty() {
                live.moves.swap_remove(index);
            }
        }
        live.recorded.push(command);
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
        !self.plugins.live.moves.is_empty()
    }

    pub(crate) fn undo_live_moves(&mut self) {
        self.plugins.live.undo = true;
    }

    /// Prepare the settings of finished movements. `flush` does not wait for the pause.
    fn poll_live_moves(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        flush: bool,
    ) -> Option<Result<LiveSettings, String>> {
        let opening = self
            .plugins
            .pending_open
            .as_ref()
            .map(|(target, _)| target.device);
        let live = &mut self.plugins.live;
        for index in 0..live.moves.len() {
            let moves = &mut live.moves[index];
            let Some(job) = &moves.job else {
                let wait = PAUSE.saturating_sub(moves.last.elapsed());
                if flush || opening == Some(moves.target.device) || wait.is_zero() {
                    moves.job = Some(Job::start(ctx, session, &moves.target, &moves.values));
                } else {
                    ctx.request_repaint_after(wait);
                }
                continue;
            };
            let result = match job.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => Err("The plug-in worker stopped.".into()),
            };
            return Some(match result {
                Ok(bytes) => {
                    let values = moves.job.take().expect("polled job").values.clone();
                    Ok(LiveSettings {
                        device: moves.target.midi_device(),
                        edit: moves.target.state_edit(
                            bytes,
                            values.keys().copied().collect(),
                            None,
                        ),
                        values,
                    })
                }
                Err(error) => {
                    let device = moves.target.device;
                    self.discard_live_moves(device);
                    Err(error)
                }
            });
        }
        None
    }

    fn discard_live_moves(&mut self, device: DeviceId) {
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
    }

    /// The project has these settings now. Later moves of the same device stay pending.
    /// Returns the state before and after the edit.
    fn finish_live_moves(
        &mut self,
        session: &ProjectSession,
        settings: &LiveSettings,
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
        moves
            .values
            .retain(|parameter, value| settings.values.get(parameter) != Some(&*value));
        if moves.values.is_empty() {
            plugins.live.moves.swap_remove(index);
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
                        let effect = ndms_session::HostedEffect::Track(device);
                        self.parameter_recording.owns(
                            stamp,
                            ndms_session::AutomationTarget::HostedEffect {
                                effect,
                                plugin,
                                parameter,
                            },
                        )
                    });
            }
        }
        if !self.device_editor.has_live_moves() {
            self.device_editor.plugins.live.undo = false;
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
            Some(Ok(settings)) => self.commit_live_move(ctx, &settings),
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

    fn commit_live_move(&mut self, ctx: &Context, settings: &LiveSettings) -> Result<(), String> {
        let session = &mut self.workspace.as_mut().expect("polled moves").session;
        let before = (session.stamp(), session.automation_override_count());
        if let Err(error) = settings.edit.apply(session) {
            self.device_editor.discard_live_moves(settings.device.id);
            return Err(error.to_string());
        }
        let after = (session.stamp(), session.automation_override_count());
        if let Some([SavedState::Insert(previous), SavedState::Insert(saved)]) =
            self.device_editor.finish_live_moves(session, settings)
        {
            self.playback
                .adopt_saved_state(settings.device, previous.as_deref(), saved.as_deref());
        }
        if before.0 != after.0 {
            let change = if before.1 == after.1 {
                crate::playback::GraphChange::PreserveRender
            } else {
                crate::playback::GraphChange::Routing
            };
            self.revision_changed_for_graph(ctx, change);
        }
        Ok(())
    }
}

impl PluginInspector {
    fn editing(&self, device: DeviceId) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|editor| editor.target.device == device)
            || self
                .pending_open
                .as_ref()
                .is_some_and(|(target, _)| target.device == device)
    }
}

impl Job {
    fn start(
        ctx: &Context,
        session: &ProjectSession,
        target: &Target,
        values: &BTreeMap<u32, f32>,
    ) -> Self {
        let cancel = Arc::new(OpenCancellation::default());
        let (tx, result) = mpsc::sync_channel(1);
        let run = {
            let ctx = ctx.clone();
            let doc = session.document().clone();
            let target = target.clone();
            let values = values.clone();
            let cancel = cancel.clone();
            move || {
                let _ = tx.send(settings_with(&doc, &target, &values, &cancel));
                ctx.request_repaint();
            }
        };
        // A failed spawn drops the sender, which the next poll reports.
        let _ = std::thread::Builder::new()
            .name("ndms-plugin-moves".into())
            .spawn(run);
        Self {
            values: values.clone(),
            cancel,
            result,
        }
    }
}

fn settings_with(
    doc: &ProjectDocument,
    target: &Target,
    values: &BTreeMap<u32, f32>,
    cancel: &OpenCancellation,
) -> Result<Vec<u8>, String> {
    let initial = target.initial_state(doc)?;
    let mut host = PluginHost::open_cancellable(
        &editor_worker()?,
        target.plugin,
        target.binary.as_ref(),
        48_000,
        LOAD_WAIT,
        cancel,
    )
    .map_err(|error| error.to_string())?;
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
