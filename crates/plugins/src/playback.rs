// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::{
    ApprovedBinary, AudioBlock, BLOCK_FRAMES, EditorInfo, EditorKeyEvent, MidiEvent,
    OpenCancellation, ParameterEvent, PluginError, PluginHost, PluginId, PluginInfo, PluginState,
    wire::{MAX_EVENTS, MAX_MIDI_EVENTS},
};

mod touches;
pub use touches::ParameterTouches;
#[cfg(unix)]
mod workgroup;
#[cfg(unix)]
pub use workgroup::{AudioUnitTarget, AudioUnitWorkgroups};

const MAX_CALLBACK_FRAMES: usize = 65_536;
const SILENCE: AudioBlock = [[0.0; 2]; BLOCK_FRAMES];
const CONTROL_QUEUE_CAPACITY: usize = 16;

/// The binary path belongs to the app installation. The project supplies neither paths nor IDs.
pub struct PlaybackConfig {
    pub worker: PathBuf,
    pub id: PluginId,
    pub sample_rate: u32,
    pub initial_state: Option<PluginState>,
    pub timeout: Duration,
}

#[derive(Debug)]
pub enum PluginCommand {
    OpenEditor,
    EditorStatus,
    ServiceEditor {
        claimed: Vec<i32>,
    },
    CloseEditor,
    SaveState,
    RestoreState(PluginState),
    SetParameter {
        id: u32,
        value: f32,
    },
    ContinueTouches(ParameterTouches),
    SetIdlePolicy {
        automatic_sleep: Option<bool>,
        editor_hold: bool,
    },
    Reset,
}

#[derive(Debug)]
pub enum PluginEvent {
    Ready(PluginInfo),
    EditorChanged(Option<EditorInfo>),
    EditorKeys {
        window: Option<EditorInfo>,
        events: Vec<EditorKeyEvent>,
    },
    StateSaved(PluginState),
    StateRestored,
    ParameterSet,
    IdlePolicySet,
    Reset,
    Failed(PluginError),
    CommandRejected(PluginError),
}

pub struct PluginControl {
    commands: SyncSender<PluginCommand>,
    touches: ParameterTouches,
    events: Consumer<PluginEvent>,
    stop: Arc<AtomicBool>,
    status: Arc<PlaybackStatus>,
    worker: Option<JoinHandle<()>>,
    cancellation: Arc<OpenCancellation>,
    finished: Receiver<()>,
}

impl PluginControl {
    pub fn try_command(&self, command: PluginCommand) -> Result<(), TrySendError<PluginCommand>> {
        self.commands.try_send(command)?;
        self.worker.as_ref().unwrap().thread().unpark();
        Ok(())
    }

    /// Live moves this worker follows between audio blocks.
    pub fn touches(&self) -> &ParameterTouches {
        &self.touches
    }

    /// Take over the live moves of the worker this one replaces. Call before audio starts.
    pub fn continue_touches(
        &mut self,
        touches: &ParameterTouches,
    ) -> Result<(), TrySendError<PluginCommand>> {
        self.try_command(PluginCommand::ContinueTouches(touches.clone()))?;
        self.touches = touches.clone();
        Ok(())
    }

    /// An instrument's values in the order of its parameters, as they were after its saved
    /// state was restored. An unreadable control is NaN. Empty until the worker is ready.
    pub fn starting_values(&self) -> &[f32] {
        self.status.values.get().map_or(&[], AsRef::as_ref)
    }

    pub fn poll_event(&mut self) -> Option<PluginEvent> {
        self.events.pop().ok()
    }

    /// For tests that read what the worker recorded: detaching and closing wait for its answer,
    /// up to the request timeout, instead of ending a worker that a busy machine slows down.
    #[doc(hidden)]
    pub fn wait_for_shutdown(&self) {
        self.cancellation.wait_for_shutdown();
    }
}

impl Drop for PluginControl {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let Some(worker) = self.worker.take() else {
            return;
        };
        worker.thread().unpark();
        // The control endpoint owns shutdown. Never wait on the audio endpoint.
        if matches!(
            self.finished
                .recv_timeout(self.cancellation.shutdown_grace()),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            self.cancellation.interrupt(true);
        }
        let _ = worker.join();
    }
}

struct PlaybackStatus {
    info: OnceLock<PluginInfo>,
    values: OnceLock<Box<[f32]>>,
    // Zero means the effect has no active worker.
    revision: AtomicU64,
    latency_frames: AtomicU32,
    continuity: AtomicU64,
}

#[derive(Clone, Copy)]
struct Block {
    sequence: u64,
    revision: u64,
    continuity: u64,
    audio: AudioBlock,
}

struct InputBlock {
    block: Block,
    sidechain: Option<AudioBlock>,
    transport: Option<crate::PluginTransport>,
    parameter_count: usize,
    midi_count: usize,
    parameters: [ParameterEvent; MAX_EVENTS],
    midi: [MidiEvent; MAX_MIDI_EVENTS],
}

/// Audio callback endpoint. Call once per 64 stereo frames, and reclaim on the control thread.
pub struct PluginEffect {
    #[cfg(unix)]
    audio_unit: Option<AudioUnitTarget>,
    input: Producer<InputBlock>,
    output: Consumer<Block>,
    status: Arc<PlaybackStatus>,
    sequence: u64,
    id: PluginId,
    sample_rate: u32,
    max_callback_frames: u32,
    worker: thread::Thread,
    dry: Option<(u64, AudioBlock)>,
    underruns: u64,
    late_blocks: u64,
}

impl PluginEffect {
    /// Wait for the last submitted tile without consuming it.
    /// Call only between simulated callbacks, after fully submitting the last tile.
    #[doc(hidden)]
    pub fn wait_for_pending_wet(&mut self, deadline: Instant) -> Result<(), String> {
        let revision = self.status.revision.load(Ordering::Acquire);
        let continuity = self.status.continuity.load(Ordering::Relaxed);
        if self.dry.is_none() {
            return Ok(());
        }
        let expected = self.sequence.wrapping_sub(1);
        loop {
            if revision == 0 || self.status.revision.load(Ordering::Acquire) != revision {
                return Err(format!(
                    "{:?} worker unavailable or changed revision while waiting for wet tile {expected}",
                    self.id
                ));
            }
            let queued = self.output.slots();
            let chunk = self.output.read_chunk(queued).expect("single consumer");
            let (head, tail) = chunk.as_slices();
            for block in head.iter().chain(tail) {
                if block.revision != revision || block.continuity != continuity {
                    continue;
                }
                let age = expected.wrapping_sub(block.sequence);
                if age == 0 {
                    return Ok(());
                } else if age > u64::MAX / 2 {
                    return Err(format!(
                        "{:?} missing wet tile {expected}, followed by queued tile {} (revision {revision}, continuity {continuity})",
                        self.id, block.sequence
                    ));
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !remaining.is_zero() {
                thread::sleep(remaining.min(Duration::from_millis(1)));
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "{:?} timed out waiting for wet tile {expected} (revision {revision}, continuity {continuity}, queued {queued}, underruns {}, late {})",
                    self.id, self.underruns, self.late_blocks
                ));
            }
        }
    }

    /// Returns the delayed block. During startup or a deadline miss, returns that block dry.
    pub fn process(&mut self, input: &AudioBlock) -> AudioBlock {
        let output = self.take_previous_block();
        self.submit_block(input);
        output
    }

    /// Call once at the beginning of each 64-frame tile, before submitting the tile.
    pub fn take_previous_block(&mut self) -> AudioBlock {
        self.take_previous_wet()
            .unwrap_or_else(|| self.dry.as_ref().map_or(SILENCE, |(_, audio)| *audio))
    }

    /// Takes the delayed wet tile, if ready, for callers with a separately aligned dry path.
    pub fn take_previous_wet(&mut self) -> Option<AudioBlock> {
        self.take_previous_wet_until(Instant::now())
    }

    /// Poll only the reply queue. The renderer shares one deadline across the graph.
    pub fn take_previous_wet_until(&mut self, deadline: Instant) -> Option<AudioBlock> {
        let revision = self.status.revision.load(Ordering::Acquire);
        let continuity = self.status.continuity.load(Ordering::Relaxed);
        let expected = self.sequence.wrapping_sub(1);
        let pending = revision != 0 && self.dry.as_ref().is_some_and(|(sent, _)| *sent == revision);
        loop {
            let Ok(block) = self.output.pop() else {
                if !pending
                    || Instant::now() >= deadline
                    || self.status.revision.load(Ordering::Acquire) != revision
                {
                    break;
                }
                std::hint::spin_loop();
                continue;
            };
            if block.revision != revision || block.continuity != continuity {
                continue;
            }
            // This endpoint is the sole producer of requests. No future tile can
            // have been submitted while the previous reply is being collected.
            if block.sequence == expected {
                return (pending && self.status.revision.load(Ordering::Acquire) == revision)
                    .then_some(block.audio);
            }
            self.late_blocks = self.late_blocks.saturating_add(1);
        }
        if pending {
            self.underruns = self.underruns.saturating_add(1);
        }
        None
    }

    /// Call after collecting the tile's 64 input frames.
    pub fn submit_block(&mut self, input: &AudioBlock) {
        self.submit_block_with_events(input, &[], &[]);
    }

    /// Queues a tile without blocking; false means input was lost and playback was reset.
    pub fn submit_block_with_events(
        &mut self,
        input: &AudioBlock,
        parameters: &[ParameterEvent],
        midi: &[MidiEvent],
    ) -> bool {
        self.submit_timed_block(input, parameters, midi, None)
    }

    pub fn submit_timed_block(
        &mut self,
        input: &AudioBlock,
        parameters: &[ParameterEvent],
        midi: &[MidiEvent],
        transport: Option<crate::PluginTransport>,
    ) -> bool {
        self.submit_block_with_sidechain(input, None, parameters, midi, transport)
    }

    pub fn submit_block_with_sidechain(
        &mut self,
        input: &AudioBlock,
        sidechain: Option<&AudioBlock>,
        parameters: &[ParameterEvent],
        midi: &[MidiEvent],
        transport: Option<crate::PluginTransport>,
    ) -> bool {
        let revision = self.status.revision.load(Ordering::Acquire);
        let queued =
            if revision == 0 || parameters.len() > MAX_EVENTS || midi.len() > MAX_MIDI_EVENTS {
                false
            } else {
                let mut packet = InputBlock {
                    block: Block {
                        sequence: self.sequence,
                        revision,
                        continuity: self.status.continuity.load(Ordering::Relaxed),
                        audio: *input,
                    },
                    transport,
                    sidechain: sidechain.copied(),
                    parameter_count: parameters.len(),
                    midi_count: midi.len(),
                    parameters: [ParameterEvent::default(); MAX_EVENTS],
                    midi: [MidiEvent::default(); MAX_MIDI_EVENTS],
                };
                packet.parameters[..parameters.len()].copy_from_slice(parameters);
                packet.midi[..midi.len()].copy_from_slice(midi);
                self.input.push(packet).is_ok()
            };
        if queued {
            self.worker.unpark();
        } else if revision != 0 {
            self.underruns = self.underruns.saturating_add(1);
            if !midi.is_empty() || !parameters.is_empty() {
                self.status.continuity.fetch_add(1, Ordering::Release);
            }
        }
        self.dry = Some((if queued { revision } else { 0 }, *input));
        self.sequence = self.sequence.wrapping_add(1);
        queued
    }

    /// Discards the old timeline's delayed audio and schedules a native reset before the next tile.
    pub fn reset_audio(&mut self) {
        self.status.continuity.fetch_add(1, Ordering::Release);
        self.dry = None;
    }

    pub fn plugin_id(&self) -> PluginId {
        self.id
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn info(&self) -> Option<&PluginInfo> {
        self.status.info.get()
    }

    pub fn is_ready(&self) -> bool {
        self.status.revision.load(Ordering::Acquire) != 0
    }

    pub fn belongs_to(&self, control: &PluginControl) -> bool {
        Arc::ptr_eq(&self.status, &control.status)
    }

    pub fn intrinsic_latency_frames(&self) -> u32 {
        self.status.latency_frames.load(Ordering::Relaxed)
    }

    /// Negotiated device capacity for oversize detection, independent of audio latency.
    pub fn max_callback_frames(&self) -> u32 {
        self.max_callback_frames
    }

    pub fn pipeline_latency_frames(&self) -> u32 {
        BLOCK_FRAMES as u32
    }

    pub fn latency_frames(&self) -> u32 {
        self.intrinsic_latency_frames()
            .saturating_add(self.pipeline_latency_frames())
    }

    /// Counts prior active submissions that did not have a wet result at their deadline.
    pub fn underruns(&self) -> u64 {
        self.underruns
    }

    /// Counts arriving wet blocks discarded because their deadline already passed.
    pub fn late_blocks(&self) -> u64 {
        self.late_blocks
    }
}

/// Starts loading on a background thread. Keep the returned control alive while the effect plays.
pub fn start_playback(
    config: PlaybackConfig,
) -> Result<(PluginControl, PluginEffect), PluginError> {
    start_playback_for_callback(config, BLOCK_FRAMES)
}

/// Size the worker queues for the device. Each processor delays audio by one tile.
pub fn start_playback_for_callback(
    config: PlaybackConfig,
    max_callback_frames: usize,
) -> Result<(PluginControl, PluginEffect), PluginError> {
    start_worker(config, None, max_callback_frames, None)
}

/// Starts playback for the exact binary or bundle approved by the caller.
pub fn start_binary_playback_for_callback(
    config: PlaybackConfig,
    approval: &ApprovedBinary,
    max_callback_frames: usize,
) -> Result<(PluginControl, PluginEffect), PluginError> {
    if config.id.binary_format() != Some(approval.format()) {
        return Err(PluginError::InvalidRequest(
            "plugin ID and approved binary format do not match",
        ));
    }
    start_worker(config, Some(approval.clone()), max_callback_frames, None)
}

/// Let the caller manage a long preparation independently of ordinary IPC requests.
pub fn prepare_playback_for_callback(
    config: PlaybackConfig,
    approval: Option<ApprovedBinary>,
    max_callback_frames: usize,
    startup_timeout: Duration,
) -> Result<(PluginControl, PluginEffect), PluginError> {
    if config.id.binary_format() != approval.as_ref().map(ApprovedBinary::format) {
        return Err(PluginError::InvalidRequest(
            "plugin ID and approved binary format do not match",
        ));
    }
    start_worker(config, approval, max_callback_frames, Some(startup_timeout))
}

fn start_worker(
    config: PlaybackConfig,
    approval: Option<ApprovedBinary>,
    max_callback_frames: usize,
    startup_timeout: Option<Duration>,
) -> Result<(PluginControl, PluginEffect), PluginError> {
    if config.id.binary_format().is_some() && approval.is_none() {
        return Err(PluginError::InvalidRequest(
            "binary plugins require explicit approval",
        ));
    }
    if !(1..=MAX_CALLBACK_FRAMES).contains(&max_callback_frames) {
        return Err(PluginError::InvalidRequest(
            "invalid maximum device callback size",
        ));
    }
    let audio_capacity = 2 * max_callback_frames.div_ceil(BLOCK_FRAMES) + 4;
    if let Some(state) = &config.initial_state {
        state.validate_for(config.id)?;
    }
    let status = Arc::new(PlaybackStatus {
        info: OnceLock::new(),
        values: OnceLock::new(),
        revision: AtomicU64::new(0),
        latency_frames: AtomicU32::new(0),
        continuity: AtomicU64::new(0),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let (input, render_input) = RingBuffer::new(audio_capacity);
    let (render_output, output) = RingBuffer::new(audio_capacity);
    let (commands, control_input) = mpsc::sync_channel(CONTROL_QUEUE_CAPACITY);
    let (events_out, events) = RingBuffer::new(CONTROL_QUEUE_CAPACITY);
    let id = config.id;
    let sample_rate = config.sample_rate;
    #[cfg(unix)]
    let (updates, workgroup) = if id.audio_unit_codes().is_some() {
        let (tx, rx) = mpsc::channel();
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    let touches = ParameterTouches::default();
    let worker_touches = touches.clone();
    let async_status = status.clone();
    let async_stop = stop.clone();
    let cancellation = Arc::new(OpenCancellation::default());
    let async_cancel = cancellation.clone();
    let (finish, finished) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("ndms-plugin-playback".into())
        .spawn(move || {
            let mut worker = PlaybackWorker {
                #[cfg(unix)]
                workgroup,
                status: async_status,
                stop: async_stop,
                render_input,
                render_output,
                touches: worker_touches,
                commands: control_input,
                events: events_out,
            };
            let result = worker.run(config, approval.as_ref(), &async_cancel, startup_timeout);
            worker.status.revision.store(0, Ordering::Release);
            if let Err(error) = result {
                let _ = worker.events.push(PluginEvent::Failed(error));
            }
            drop(finish);
        })?;
    let effect = PluginEffect {
        #[cfg(unix)]
        audio_unit: updates.map(|updates| AudioUnitTarget {
            updates,
            thread: worker.thread().clone(),
            cancellation: cancellation.clone(),
        }),
        input,
        output,
        status: status.clone(),
        sequence: 0,
        id,
        sample_rate,
        max_callback_frames: max_callback_frames as u32,
        worker: worker.thread().clone(),
        dry: None,
        underruns: 0,
        late_blocks: 0,
    };
    Ok((
        PluginControl {
            touches,
            commands,
            events,
            stop,
            status,
            worker: Some(worker),
            cancellation,
            finished,
        },
        effect,
    ))
}

struct PlaybackWorker {
    #[cfg(unix)]
    workgroup: Option<Receiver<workgroup::Update>>,
    status: Arc<PlaybackStatus>,
    stop: Arc<AtomicBool>,
    render_input: Consumer<InputBlock>,
    render_output: Producer<Block>,
    commands: Receiver<PluginCommand>,
    touches: ParameterTouches,
    events: Producer<PluginEvent>,
}

impl PlaybackWorker {
    fn run(
        &mut self,
        config: PlaybackConfig,
        approval: Option<&ApprovedBinary>,
        cancellation: &OpenCancellation,
        startup_timeout: Option<Duration>,
    ) -> Result<(), PluginError> {
        let mut host = PluginHost::open_cancellable(
            &config.worker,
            config.id,
            approval,
            config.sample_rate,
            startup_timeout.unwrap_or(config.timeout),
            cancellation,
        )?;
        if let Some(state) = config.initial_state {
            host.restore_state(&state)?;
        }
        host.set_request_timeout(config.timeout)?;
        #[cfg(unix)]
        if !host.supports_au_workgroup {
            self.workgroup = None;
        }
        if host.info().instrument {
            let _ = self.status.values.set(starting_values(&mut host)?);
        }
        let mut revision = 1;
        self.status
            .latency_frames
            .store(host.info().latency_frames, Ordering::Relaxed);
        let _ = self.status.info.set(host.info().clone());
        self.status.revision.store(revision, Ordering::Release);
        let _ = self.events.push(PluginEvent::Ready(host.info().clone()));
        let mut previous: Option<(u64, u64)> = None;
        let mut applied = touches::Applied::default();
        #[cfg(unix)]
        let mut binding = workgroup::Binding::default();
        while !self.stop.load(Ordering::Acquire) {
            // Reserve one slot for a terminal error if the control consumer is stalled.
            let command = (self.events.slots() > 1)
                .then(|| self.commands.try_recv().ok())
                .flatten();
            // A state request sent after a move must include it.
            applied.follow(&self.touches, &mut host)?;
            if let Some(PluginCommand::ContinueTouches(shared)) = command {
                self.touches = shared;
                applied = touches::Applied::default();
                continue;
            }
            if let Some(command) = command {
                let (event, invalidates_audio) = match handle_command(&mut host, command) {
                    Ok(result) => result,
                    Err(
                        error @ (PluginError::InvalidRequest(_)
                        | PluginError::InvalidState
                        | PluginError::Rejected(_)),
                    ) => (PluginEvent::CommandRejected(error), false),
                    Err(error) => return Err(error),
                };
                if invalidates_audio {
                    revision = revision.wrapping_add(1).max(1);
                    self.status.revision.store(revision, Ordering::Release);
                }
                let _ = self.events.push(event);
            }
            let packet = self.render_input.pop();
            #[cfg(unix)]
            if let Some(updates) = &self.workgroup {
                binding.poll(updates, &mut host, packet.is_ok())?;
            }
            if let Ok(mut packet) = packet {
                let mut block = packet.block;
                if block.revision != revision
                    || block.continuity != self.status.continuity.load(Ordering::Acquire)
                {
                    continue;
                }
                if previous.is_some_and(|(sequence, continuity)| {
                    sequence.wrapping_add(1) != block.sequence || continuity != block.continuity
                }) {
                    host.reset()?;
                }
                previous = Some((block.sequence, block.continuity));
                applied.override_events(&mut packet.parameters[..packet.parameter_count]);
                block.audio = host.process_block_with_sidechain(
                    &block.audio,
                    packet.sidechain.as_ref(),
                    &packet.parameters[..packet.parameter_count],
                    &packet.midi[..packet.midi_count],
                    packet.transport,
                )?;
                let _ = self.render_output.push(block);
            } else {
                thread::park_timeout(Duration::from_micros(200));
            }
        }
        self.status.revision.store(0, Ordering::Release);
        host.close()
    }
}

fn starting_values(host: &mut PluginHost) -> Result<Box<[f32]>, PluginError> {
    let ids: Vec<_> = host.info().parameters.iter().map(|p| p.id).collect();
    ids.into_iter()
        .map(|id| match host.parameter(id) {
            Ok(value) => Ok(value),
            Err(PluginError::InvalidRequest(_) | PluginError::Rejected(_)) => Ok(f32::NAN),
            Err(error) => Err(error),
        })
        .collect()
}

fn handle_command(
    host: &mut PluginHost,
    command: PluginCommand,
) -> Result<(PluginEvent, bool), PluginError> {
    Ok(match command {
        PluginCommand::OpenEditor => (PluginEvent::EditorChanged(Some(host.open_editor()?)), false),
        PluginCommand::EditorStatus => (PluginEvent::EditorChanged(host.editor_status()?), false),
        PluginCommand::ServiceEditor { claimed } => {
            let (window, events) = host.service_editor(&claimed)?;
            (PluginEvent::EditorKeys { window, events }, false)
        }
        PluginCommand::CloseEditor => {
            host.close_editor()?;
            (PluginEvent::EditorChanged(None), false)
        }
        PluginCommand::SaveState => (PluginEvent::StateSaved(host.save_state()?), false),
        PluginCommand::RestoreState(state) => {
            let latency = host.info().latency_frames;
            host.restore_state(&state)?;
            if host.info().latency_frames != latency {
                return Err(PluginError::Protocol(
                    "hosted latency changed; prepare a new playback graph",
                ));
            }
            host.reset()?;
            (PluginEvent::StateRestored, true)
        }
        PluginCommand::SetParameter { id, value } => {
            host.set_parameter(id, value)?;
            (PluginEvent::ParameterSet, true)
        }
        PluginCommand::ContinueTouches(_) => unreachable!("the worker loop switches its moves"),
        PluginCommand::SetIdlePolicy {
            automatic_sleep,
            editor_hold,
        } => {
            if let Some(automatic_sleep) = automatic_sleep {
                host.set_automatic_sleep(automatic_sleep)?;
            }
            host.set_editor_hold(editor_hold)?;
            (PluginEvent::IdlePolicySet, false)
        }
        PluginCommand::Reset => {
            host.reset()?;
            (PluginEvent::Reset, true)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_wet_block_is_discarded_instead_of_played_out_of_order() {
        let (input, _render_input) = RingBuffer::new(4);
        let (mut render_output, output) = RingBuffer::new(4);
        let status = Arc::new(PlaybackStatus {
            info: OnceLock::new(),
            values: OnceLock::new(),
            revision: AtomicU64::new(1),
            latency_frames: AtomicU32::new(0),
            continuity: AtomicU64::new(0),
        });
        let silence = [[0.0; 2]; BLOCK_FRAMES];
        let dry = [[0.125, 0.25]; BLOCK_FRAMES];
        let wet = [[0.375, 0.5]; BLOCK_FRAMES];
        let mut effect = PluginEffect {
            #[cfg(unix)]
            audio_unit: None,
            input,
            output,
            status,
            sequence: 0,
            id: PluginId::AppleLowPass,
            sample_rate: 48_000,
            max_callback_frames: 64,
            worker: thread::current(),
            dry: None,
            underruns: 0,
            late_blocks: 0,
        };
        assert_eq!(effect.process(&dry), silence);
        assert_eq!(effect.process(&dry), dry);
        assert!(
            render_output
                .push(Block {
                    sequence: 0,
                    revision: 1,
                    continuity: 0,
                    audio: wet
                })
                .is_ok()
        );
        assert_eq!(effect.process(&silence), dry);
        assert!(
            render_output
                .push(Block {
                    sequence: 2,
                    revision: 1,
                    continuity: 0,
                    audio: wet
                })
                .is_ok()
        );
        assert_eq!(effect.process(&silence), wet);
        assert_eq!(effect.underruns(), 2);
        assert_eq!(effect.late_blocks(), 1);
        effect.reset_audio();
        assert!(
            render_output
                .push(Block {
                    sequence: 3,
                    revision: 1,
                    continuity: 0,
                    audio: wet
                })
                .is_ok()
        );
        assert_eq!(effect.take_previous_block(), silence);
        effect.submit_block(&dry);
        assert_eq!(effect.take_previous_block(), dry);
    }

    #[test]
    fn large_callbacks_still_consume_each_tile_one_block_later() {
        let (input, _render_input) = RingBuffer::new(12);
        let (mut render_output, output) = RingBuffer::new(12);
        let status = Arc::new(PlaybackStatus {
            info: OnceLock::new(),
            values: OnceLock::new(),
            revision: AtomicU64::new(1),
            latency_frames: AtomicU32::new(17),
            continuity: AtomicU64::new(0),
        });
        let mut effect = PluginEffect {
            #[cfg(unix)]
            audio_unit: None,
            input,
            output,
            status,
            sequence: 0,
            id: PluginId::AppleLowPass,
            sample_rate: 48_000,
            max_callback_frames: 512,
            worker: thread::current(),
            dry: None,
            underruns: 0,
            late_blocks: 0,
        };
        assert_eq!(effect.take_previous_wet(), None);
        for sequence in 0..8 {
            effect.submit_block(&SILENCE);
            if sequence == 7 {
                for (revision, continuity) in [(0, 0), (1, 1)] {
                    assert!(
                        render_output
                            .push(Block {
                                sequence,
                                revision,
                                continuity,
                                audio: SILENCE
                            })
                            .is_ok()
                    );
                }
                let error = effect.wait_for_pending_wet(Instant::now()).unwrap_err();
                assert!(
                    error.contains("timed out waiting for wet tile 7"),
                    "{error}"
                );
            }
            assert!(
                render_output
                    .push(Block {
                        sequence,
                        revision: 1,
                        continuity: 0,
                        audio: [[sequence as f32, 0.0]; BLOCK_FRAMES],
                    })
                    .is_ok()
            );
            effect.wait_for_pending_wet(Instant::now()).unwrap();
            assert_eq!(
                effect.take_previous_wet(),
                Some([[sequence as f32, 0.0]; BLOCK_FRAMES])
            );
        }
        effect.submit_block(&SILENCE);
        assert_eq!(effect.pipeline_latency_frames(), 64);
        assert_eq!(effect.latency_frames(), 81);
        assert_eq!(effect.underruns(), 0);
        assert_eq!(effect.late_blocks(), 0);
        assert!(
            render_output
                .push(Block {
                    sequence: 9,
                    revision: 1,
                    continuity: 0,
                    audio: SILENCE
                })
                .is_ok()
        );
        let error = effect.wait_for_pending_wet(Instant::now()).unwrap_err();
        assert!(
            error.contains("missing wet tile 8, followed by queued tile 9"),
            "{error}"
        );
    }
}
