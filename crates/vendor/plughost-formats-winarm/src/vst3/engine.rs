//! A plugin's processing side, shared between the thread that owns the plugin and one processing
//! thread.
//!
//! Lock ownership, following the VST3 threading model: the engine mutex guards the processor and
//! the component's processing lifecycle. `process` holds it for one block; the owning thread takes
//! it for `setupProcessing`, `setActive`, `setProcessing`, bus negotiation, component state, and
//! the flush that delivers pending edits. The edit controller is never called from the processing
//! thread: the owning thread calls it directly, under this mutex only for the MIDI assignments,
//! note expression ranges and MPE mappings it reads while the plugin prepares, when no block
//! processes, and values the processor reports back reach it through [`ParameterCache`]. The latency and tail getters are owning
//! thread calls too: the latency is read as the plugin activates, the tail when the owning thread
//! asks for the timing, under this mutex so not while a block processes, and the processing
//! thread reads both from [`Prepared`]. The bus, event bus and sample size queries VST3 allows
//! only while the processor does not process are read before the plugin activates and answered
//! from [`Prepared`] while it is prepared.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use super::audio::Queried;
use super::{int32, uint32};
use plughost_core::internal::{Midi1, to_midi1, to_note_event, ump_group};
use plughost_core::render::Tail;
use plughost_core::{
    AudioBusInfo, AudioConfig, AudioDirection, EventData, ExpressionKind, Layout, MAX_NOTE_ID,
    Message, ParameterChange, PluginTiming, ProcessConfig, ProcessMode, Sample, SampleFormat,
};
use vst3::Steinberg::Vst::ControllerNumbers_::{
    kAfterTouch, kCountCtrlNumber, kCtrlProgramChange, kPitchBend,
};
use vst3::Steinberg::Vst::DataEvent_::DataTypes_;
use vst3::Steinberg::Vst::Event_::{EventTypes, EventTypes_};
use vst3::Steinberg::Vst::ProcessContext_::StatesAndFlags_;
use vst3::Steinberg::Vst::{
    AudioBusBuffers, DataEvent, Event, Event__type0, IAudioProcessor, IAudioProcessorTrait,
    IComponentTrait, NoteExpressionValueEvent, NoteOffEvent, NoteOnEvent, ParamID,
    PolyPressureEvent, ProcessContext, ProcessData, ProcessModes_, ProcessSetup, RestartFlags_,
    SymbolicSampleSizes_, kInfiniteTail,
};
use vst3::Steinberg::kResultOk;
use vst3::{ComPtr, ComWrapper};

use super::buffers::AudioBuffers;
use super::errors::Vst3Error;
use super::host::{ComponentHandler, EventList, OutputEventList, ParameterChanges, ParameterInput};
use super::input_notes::InputNotes;
use super::instance::{
    Instance, Midi2Controller, MidiAssignment, midi_assignments, midi2_assignments,
    note_expression_ranges, physical_ui_mappings,
};
use super::midi_learn::LiveControllers;
use super::note_expression;
use super::parameter_cache::ParameterCache;
use crate::errors::Error;
use crate::hosted::{BlockProcessor, MpeZones};
use crate::mpe::{CarriedZone, MAX_EXPANSION, MpeInput};

const RESTART_REQUIRED: i32 = RestartFlags_::kIoChanged | RestartFlags_::kReloadComponent;
/// Room for the system exclusive messages a block's packets translate to: a packet holds at most
/// six bytes, eight with F0 and F7, and a block at most `MAX_BLOCK_EVENTS` packets.
const PACKET_SYSEX_BYTES: usize =
    (plughost_core::internal::SYSEX_PACKET_BYTES + 2) * plughost_core::MAX_BLOCK_EVENTS;
/// The message type of MIDI 2.0 channel voice messages, and the opcodes of those that reach a
/// parameter through the MIDI mappings (M2-104-UM).
const MIDI2_VOICE: u32 = 0x4;
const REGISTERED_CONTROLLER: u8 = 0x2;
const ASSIGNABLE_CONTROLLER: u8 = 0x3;
const CONTROL_CHANGE: u8 = 0xB;
const CHANNEL_PRESSURE: u8 = 0xD;
const PITCH_BEND: u8 = 0xE;

pub(crate) struct Engine {
    /// `None` once the plugin is closed. The owning thread takes the instance out for queries
    /// it may make while the plugin processes (see [`Engine::handle`]).
    pub instance: Option<Arc<Instance>>,
    pub prepared: Option<Prepared>,
    /// Blocks go on while a restart request waits (see `BlockProcessor::defer_restart`).
    pub restart_deferred: bool,
    /// Where blocks queue the controllers no MIDI mapping assigns, for a controller that
    /// implements MIDI learn (see `BlockProcessor::set_midi_learn`).
    pub midi_learn: Option<Arc<LiveControllers>>,
    /// Whether the application turned MPE on (see `BlockProcessor::set_mpe`).
    pub mpe: bool,
    /// The MPE zones the next preparation starts from: those of the last one, or another
    /// instance's (see `BlockProcessor::set_mpe_zones`).
    pub mpe_zones: Vec<[CarriedZone; 2]>,
}

pub(crate) struct Prepared {
    pub config: ProcessConfig,
    pub audio_config: AudioConfig,
    pub audio_buses: Vec<AudioBusInfo>,
    /// The other queries, read before the plugin activated.
    pub queried: Queried,
    pub context_requirements: Option<u32>,
    /// The latency the plugin reported as it activated, which holds until it activates again.
    latency: u32,
    tail: Tail,
    buffers: AudioBuffers,
    /// One silent frame on every bus, for [`Engine::flush_with_audio`].
    silence: AudioBuffers,
    position: i64,
    parameters: Arc<ParameterCache>,
    /// Per cached parameter: the value the processor has, as far as the host knows.
    held: Vec<Held>,
    /// Metadata indices whose queue was resolved during the last assembly, including flushes.
    queued: Vec<usize>,
    /// The controller's edits the last call sent, kept queued until it succeeds; room for every
    /// pending edit, so copying them does not allocate.
    sent: Vec<(ParamID, vst3::Steinberg::Vst::ParamValue)>,
    /// The handler's count of takes when they were copied.
    taken: u64,
    values_generation: u32,
    /// The block's validated automation: parameter index, offset, value.
    automation: Vec<(usize, i32, f64)>,
    /// The next block's validated ramp segments, in start order: parameter index, first and
    /// last offset, and the values there. Cleared by that block.
    segments: Vec<(usize, i32, i32, f64, f64)>,
    /// Translated block inputs, reused after their native event count has been checked.
    inputs: Vec<(usize, NativeInput)>,
    /// The staged block's MIDI system messages, which VST3 has no event for.
    undelivered_system: u64,
    /// The staged block's Universal MIDI Packets that reach the plugin in no form.
    undelivered_ump: u64,
    /// The system exclusive messages the staged block's packets translate to, which staged data
    /// events point into. It never grows past the room reserved, so the pointers stay valid
    /// through the process call.
    packet_sysex: Vec<u8>,
    /// The ID the next note on of a packet gets: VST3 reaches a note with an expression by its ID
    /// alone, and MIDI 2.0 addresses notes by key.
    packet_note_id: u32,
    changes: ComWrapper<ParameterChanges>,
    output_changes: ComWrapper<ParameterChanges>,
    events: ComWrapper<EventList>,
    /// The notes `events` started and have not ended.
    notes: InputNotes,
    /// Where a block's notes are followed while its native events are counted.
    counted: InputNotes,
    output_events: ComWrapper<OutputEventList>,
    /// Per event input port, whether it is active; events reach only active ports.
    pub event_inputs: Vec<bool>,
    /// Event input buses the plugin declares. A controller-only port beyond them takes
    /// controllers alone.
    pub event_buses: usize,
    /// MIDI controller assignments by (event bus, channel, controller number).
    pub midi_assignments: HashMap<(u8, u8, u8), MidiAssignment>,
    /// MIDI 2.0 registered and assignable controller assignments (`IMidiMapping2`).
    pub midi2_assignments: HashMap<Midi2Controller, ParamID>,
    /// The ranges the plugin gives its own note expressions.
    pub expression_ranges: note_expression::Ranges,
    /// MPE, for a plugin with note expressions.
    pub mpe: Option<Box<MpeInput>>,
    /// What an event the MPE takes becomes.
    expanded: Vec<plughost_core::Event<'static>>,
}

/// A parameter's last point sent to the processor: its value (NaN when unknown) and the block
/// position and offset it was sent at.
#[derive(Clone, Copy)]
struct Held {
    value: f64,
    block: i64,
    offset: i32,
    /// The queue resolved for this parameter, cleared before the next input assembly.
    queue: Option<usize>,
}

impl Held {
    /// The point that keeps the previous value until a new point at `offset` of the block at
    /// `position`: none at the start of the block, when the value is unknown, or when this block
    /// already has a point right before or at `offset`.
    fn hold_before(self, position: i64, offset: i32) -> Option<(i32, f64)> {
        let queued_before = self.block == position && self.offset >= offset - 1;
        (offset > 0 && !self.value.is_nan() && !queued_before).then_some((offset - 1, self.value))
    }

    /// The points of a segment from `from` at offset `first` to `to` at `last` of the block at
    /// `position`, a point when they are one offset: the hold [`Held::hold_before`] gives, the
    /// start and the end. No hold comes before the end, which the plugin reaches by
    /// interpolating from the start, and no two points share an offset, where a queue would keep
    /// only one.
    fn segment(
        self,
        position: i64,
        first: i32,
        last: i32,
        from: f64,
        to: f64,
    ) -> [Option<(i32, f64)>; 3] {
        [
            self.hold_before(position, first),
            Some((first, from)),
            (last > first).then_some((last, to)),
        ]
    }
}

const UNKNOWN: Held = Held {
    value: f64::NAN,
    block: -1,
    offset: 0,
    queue: None,
};

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;

pub(crate) type Shared = Arc<Mutex<Engine>>;

pub(crate) fn lock(engine: &Shared) -> MutexGuard<'_, Engine> {
    engine
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Engine {
    /// Turns MPE on or off, unless it already is (see `BlockProcessor::set_mpe`).
    pub(crate) fn set_mpe(&mut self, enabled: bool) {
        if self.mpe == enabled {
            return;
        }
        self.mpe = enabled;
        self.mpe_zones.clear();
        if let Some(mpe) = self
            .prepared
            .as_mut()
            .and_then(|prepared| prepared.mpe.as_mut())
        {
            mpe.set(enabled);
        }
    }

    pub(crate) fn instance(&self) -> Result<&Instance, Vst3Error> {
        self.instance.as_deref().ok_or(Vst3Error::Closed)
    }

    /// The instance, for the owning thread's calls without the engine lock, which the processing
    /// thread takes for each block: `getState`, which VST3 allows while the processor processes,
    /// and the queries while the plugin is not prepared and nothing processes.
    pub(crate) fn handle(&self) -> Result<Arc<Instance>, Vst3Error> {
        self.instance.clone().ok_or(Vst3Error::Closed)
    }

    /// Negotiates the main bus layouts, sets up processing, and activates the plugin.
    pub(crate) fn prepare(
        &mut self,
        config: &ProcessConfig,
        parameters: &Arc<ParameterCache>,
    ) -> Result<(), Vst3Error> {
        let audio = self.instance()?.main_audio_config(config)?;
        self.prepare_audio(&audio, parameters)?;
        if let Some(prepared) = &mut self.prepared {
            prepared.config = *config;
        }
        Ok(())
    }

    pub(crate) fn prepare_audio(
        &mut self,
        config: &AudioConfig,
        parameters: &Arc<ParameterCache>,
    ) -> Result<Vec<AudioBusInfo>, Vst3Error> {
        config.validate().map_err(Vst3Error::Input)?;
        if config.configuration.is_some() {
            return Err(Vst3Error::AudioConfigurationsUnsupported);
        }
        self.unprepare();
        let instance = self.instance()?;
        let queried = instance.queried()?;
        instance.handler.take_restart_flags();
        let processor = &instance.processor;
        if process_mode(config.mode).is_none() {
            return Err(Vst3Error::ProcessModeUnsupported(config.mode));
        }
        let sample_size = symbolic_sample_size(config.sample_format);
        // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
        if unsafe { processor.canProcessSampleSize(sample_size) } != kResultOk {
            return Err(Vst3Error::SampleFormatUnsupported(config.sample_format));
        }
        let audio_buses = instance.negotiate_audio(config)?;
        let buffers = AudioBuffers::new(&audio_buses, config.sample_format, config.max_block_size)?;
        let silence = silent_frame(audio_buses.clone(), config.sample_format)?;
        let limit = plughost_core::MAX_BLOCK_EVENTS;
        // Pending edits and the block's inputs each take up to `limit` parameters. Inputs after
        // the start of the block take a second point that holds the previous value until them;
        // a segment, which takes the room of two inputs, takes at most three points.
        let changes = ComWrapper::new(ParameterChanges::new(2 * limit, 3 * limit)?);
        let output_changes = ComWrapper::new(ParameterChanges::latest(limit)?);
        // A note off or an expression without an ID becomes one event per note on its key.
        let events = ComWrapper::new(EventList::new(2 * limit)?);
        let notes = InputNotes::new()?;
        let counted = InputNotes::new()?;
        let output_events = ComWrapper::new(OutputEventList::new()?);
        let automation = scratch(limit)?;
        // A segment takes the room of two points.
        let segments = scratch(limit / 2)?;
        let queued = scratch(2 * limit)?;
        let inputs = scratch(2 * limit)?;
        let mut setup = ProcessSetup {
            processMode: process_mode(config.mode).unwrap_or_default(),
            symbolicSampleSize: sample_size,
            maxSamplesPerBlock: config.max_block_size as i32,
            sampleRate: config.sample_rate,
        };
        // SAFETY: a ComPtr keeps the interface alive, and `setup` is a local.
        let result = unsafe { processor.setupProcessing(&mut setup) };
        if result != kResultOk {
            return Err(Vst3Error::SetupRejected(result));
        }
        let event_inputs = instance.activate_events(&config.events)?;
        let event_buses = instance.event_buses();
        let midi_assignments = midi_assignments(&instance.controller, parameters, &event_inputs);
        let midi2_assignments = midi2_assignments(&instance.controller, &event_inputs);
        let packet_sysex = scratch(PACKET_SYSEX_BYTES)?;
        let expression_ranges = note_expression_ranges(&instance.controller, event_buses);
        let mpe = physical_ui_mappings(&instance.controller, event_buses).map(|gestures| {
            let mut mpe = Box::new(MpeInput::new(gestures, self.mpe));
            mpe.set_zones(&self.mpe_zones);
            mpe
        });
        let expanded = scratch(if mpe.is_some() { MAX_EXPANSION } else { 0 })?;
        // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
        let result = unsafe { instance.component.setActive(1) };
        if result != kResultOk {
            return Err(Vst3Error::Activate(result));
        }
        let latency = activated(processor);
        let tail = tail(processor);
        // Restart requests made while taking this configuration are about the configuration
        // itself; kept, they would ask for the same preparation again forever.
        instance.handler.take_restart_flags();
        self.prepared = Some(Prepared {
            config: ProcessConfig::new(
                config.sample_rate,
                config.max_block_size,
                config.sample_format,
                main_layout(&audio_buses, AudioDirection::Input),
                main_layout(&audio_buses, AudioDirection::Output),
            )
            .with_mode(config.mode),
            audio_config: config.clone(),
            audio_buses: audio_buses.clone(),
            queried,
            context_requirements: {
                use vst3::Steinberg::Vst::{
                    IProcessContextRequirements, IProcessContextRequirementsTrait,
                };
                processor
                    .cast::<IProcessContextRequirements>()
                    // SAFETY: a ComPtr keeps the interface alive, and the call takes no arguments.
                    .map(|requirements| unsafe { requirements.getProcessContextRequirements() })
            },
            latency,
            tail,
            buffers,
            silence,
            position: 0,
            parameters: Arc::clone(parameters),
            held: vec![UNKNOWN; parameters.len()],
            queued,
            sent: Vec::with_capacity(plughost_core::MAX_BLOCK_EVENTS),
            taken: 0,
            values_generation: instance.handler.values_generation(),
            automation,
            segments,
            inputs,
            undelivered_system: 0,
            undelivered_ump: 0,
            packet_sysex,
            packet_note_id: MAX_NOTE_ID,
            changes,
            output_changes,
            events,
            notes,
            counted,
            output_events,
            event_inputs,
            event_buses,
            midi_assignments,
            midi2_assignments,
            expression_ranges,
            mpe,
            expanded,
        });
        Ok(audio_buses)
    }

    /// Stops processing and deactivates the plugin.
    pub(crate) fn unprepare(&mut self) {
        if let Some(mpe) = self
            .prepared
            .as_ref()
            .and_then(|prepared| prepared.mpe.as_ref())
        {
            self.mpe_zones = mpe.zones();
        }
        if let (Some(_), Some(instance)) = (self.prepared.take(), &self.instance) {
            // SAFETY: ComPtrs keep the interfaces alive, and the calls take plain values.
            unsafe {
                instance.processor.setProcessing(0);
                instance.component.setActive(0);
            }
        }
    }

    /// Clears the processor's internal audio state the way VST3 defines it: deactivating and
    /// reactivating keeps the configuration and parameters. Does nothing unless prepared.
    pub(crate) fn reset(&mut self) -> Result<(), Vst3Error> {
        let instance = self.instance()?;
        if self.prepared.is_none() {
            return Ok(());
        }
        // Activating again applies a changed latency but not a new bus configuration, so a
        // restart the plugin asked for before still stands.
        let requested = instance.handler.restart_flags() & RESTART_REQUIRED;
        let activation = {
            let _call = crate::float_mode::PluginCall::enter();
            // SAFETY: ComPtrs keep the interfaces alive, and the calls take plain values.
            let result = unsafe {
                instance.processor.setProcessing(0);
                instance.component.setActive(0);
                instance.component.setActive(1)
            };
            if result == kResultOk {
                Ok(activated(&instance.processor))
            } else {
                Err(result)
            }
        };
        let latency = match activation {
            Ok(latency) => latency,
            Err(result) => {
                if let Some(mpe) = self.prepared.take().and_then(|prepared| prepared.mpe) {
                    self.mpe_zones = mpe.zones();
                }
                return Err(Vst3Error::Activate(result));
            }
        };
        let tail = tail(&instance.processor);
        // Requests made while activating again are about the configuration it keeps.
        instance.handler.take_restart_flags();
        instance.handler.restore_restart_flags(requested);
        if let Some(prepared) = &mut self.prepared {
            prepared.notes.clear();
            prepared.output_events.forget_notes();
            if let Some(mpe) = &mut prepared.mpe {
                mpe.end_notes();
            }
            prepared.latency = latency;
            prepared.tail = tail;
        }
        Ok(())
    }

    /// Processes one block, with the segments staged for it; `produced` receives the plugin's
    /// output events in offset order, on their event bus indices.
    pub(crate) fn process<S: Sample>(
        &mut self,
        context: &plughost_core::BlockContext,
        input: &[&[S]],
        output: &mut [&mut [S]],
        changes: &[ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), Vst3Error> {
        let result = self.process_block(context, input, output, changes, events, produced);
        if let Some(prepared) = &mut self.prepared {
            prepared.segments.clear();
        }
        result
    }

    /// Stages ramp segments for the next block (see `BlockProcessor::stage_ramps`), validated
    /// as its points are.
    pub(crate) fn stage_ramps(
        &mut self,
        ramps: &[plughost_core::render::AutomationRamp],
    ) -> Result<(), Vst3Error> {
        if let Some(prepared) = &mut self.prepared {
            prepared.segments.clear();
        }
        if ramps.is_empty() {
            return Ok(());
        }
        let prepared = self.prepared.as_mut().ok_or(Vst3Error::NotPrepared)?;
        let staged = Self::stage_segments(prepared, ramps);
        if staged.is_err() {
            prepared.segments.clear();
        }
        staged
    }

    /// Stages `ramps`, in start order, as [`Engine::stage_ramps`] does.
    fn stage_segments(
        prepared: &mut Prepared,
        ramps: &[plughost_core::render::AutomationRamp],
    ) -> Result<(), Vst3Error> {
        if ramps.len() > prepared.segments.capacity() {
            return Err(Vst3Error::Input(plughost_core::InputError::EventCapacity));
        }
        for ramp in ramps {
            let index = prepared.parameters.index(ramp.id).ok_or(Vst3Error::Input(
                plughost_core::InputError::UnknownParameter { id: ramp.id },
            ))?;
            let info = prepared.parameters.info(index);
            let value = |offset: usize, value: f64| {
                info.change_value(&ParameterChange::new(ramp.id, offset, value))
                    .map_err(Vst3Error::Input)
            };
            let (from, to) = (value(ramp.start, ramp.from)?, value(ramp.end, ramp.to)?);
            let offset = |offset: usize| {
                i32::try_from(offset)
                    .map_err(|_| Vst3Error::Input(plughost_core::InputError::Automation))
            };
            let (first, last) = (offset(ramp.start)?, offset(ramp.end)?);
            let ordered = prepared
                .segments
                .last()
                .is_none_or(|&(_, previous, ..)| previous <= first);
            if first > last || !ordered {
                return Err(Vst3Error::Input(plughost_core::InputError::Automation));
            }
            prepared.segments.push((index, first, last, from, to));
        }
        Ok(())
    }

    fn process_block<S: Sample>(
        &mut self,
        context: &plughost_core::BlockContext,
        input: &[&[S]],
        output: &mut [&mut [S]],
        changes: &[ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), Vst3Error> {
        produced.clear();
        let instance = self.instance.as_ref().ok_or(Vst3Error::Closed)?;
        // The owning thread deactivates and prepares again; the processing thread only reports,
        // unless the restart is deferred.
        let flags = instance.handler.restart_flags();
        if !self.restart_deferred && flags & RESTART_REQUIRED != 0 {
            return Err(Vst3Error::RestartRequired(flags));
        }
        let learn = self.midi_learn.as_deref();
        let prepared = self.prepared.as_mut().ok_or(Vst3Error::NotPrepared)?;
        if S::FORMAT != prepared.config.sample_format {
            return Err(Vst3Error::Input(
                plughost_core::InputError::AudioSampleFormat,
            ));
        }
        // A segment takes the room of its two ends.
        plughost_core::internal::validate_block(
            context,
            prepared.config.sample_rate,
            changes.len() + 2 * prepared.segments.len(),
            events,
            |port| prepared.event_inputs.get(port).copied().unwrap_or(false),
        )
        .map_err(Vst3Error::Input)?;
        let frames = context.frames;
        if !plughost_core::internal::buffers_fit(
            input,
            output,
            prepared.buffers.channels(),
            frames,
            prepared.config.max_block_size,
        ) {
            return Err(Vst3Error::Input(plughost_core::InputError::AudioBuffers));
        }
        if !plughost_core::internal::changes_fit(changes, frames)
            || prepared
                .segments
                .iter()
                .any(|&(_, _, last, ..)| last as usize >= frames)
        {
            return Err(Vst3Error::Input(plughost_core::InputError::Automation));
        }
        if frames == 0 {
            return Ok(());
        }
        // VST3 has no per-note parameters: no parameter names a note scope, so this refuses every
        // note parameter.
        for event in events {
            if let EventData::NoteParameter(change) = event.data {
                prepared
                    .parameters
                    .find(change.id)
                    .ok_or(plughost_core::InputError::UnknownParameter { id: change.id })
                    .and_then(|info| info.note_change_value(&change))
                    .map_err(Vst3Error::Input)?;
            }
        }
        // A note off or an expression without an ID becomes one event per note on its key.
        if prepared.stage_inputs(events) > prepared.events.limit() {
            return Err(Vst3Error::Input(plughost_core::InputError::EventCapacity));
        }
        prepared.stage_automation(changes)?;
        prepared.buffers.bind(input, output, 0..frames)?;
        // The block goes to the processor now; its system messages do not.
        let undelivered = &instance.handler.undelivered;
        undelivered.add_system(prepared.undelivered_system);
        undelivered.add_ump(prepared.undelivered_ump);
        {
            // The cloned COM owner lets the writer borrow the queues while Prepared updates
            // held values and notes. Its locks are released before any plugin callback.
            let changes = prepared.changes.clone();
            let mut input = changes.begin_input();
            prepared.begin(&instance.handler, &mut input, true);
            prepared.push_inputs(&mut input, learn);
        }
        let result = call_process(instance, prepared, context);
        prepared.buffers.clear();
        prepared.position += frames as i64;
        prepared.take_outputs(&instance.handler);
        if result != kResultOk {
            prepared.output_events.discard();
            return Err(Vst3Error::Process(result));
        }
        prepared.delivered(&instance.handler, true);
        prepared.output_events.take(produced, frames);
        Ok(())
    }

    /// Sends the edits no process call has carried yet with one that carries no audio
    /// (`numSamples = 0`); the next block carries them again (see [`ComponentHandler`]). Events the
    /// plugin outputs meanwhile go with the next block.
    pub(crate) fn flush(&mut self, parameters: &ParameterCache) -> Result<(), Vst3Error> {
        let instance = self.instance.as_ref().ok_or(Vst3Error::Closed)?;
        if !instance.handler.has_pending() {
            return Ok(());
        }
        let Some(prepared) = self.prepared.as_mut() else {
            return flush_inactive(instance, parameters);
        };
        prepared.flush(instance, false)
    }

    /// As [`Self::flush`], with one silent frame, whose output is dropped, so that a plugin that
    /// reads no edits from a call without audio has them all. The plugin's tails and modulation
    /// move by that frame. A plugin that waits to be prepared again is not given audio on the buses
    /// it may have changed, and gets the edits as from [`Self::flush`].
    pub(crate) fn flush_with_audio(
        &mut self,
        parameters: &ParameterCache,
    ) -> Result<(), Vst3Error> {
        let instance = self.instance.as_ref().ok_or(Vst3Error::Closed)?;
        if !self.restart_deferred && instance.handler.restart_flags() & RESTART_REQUIRED != 0 {
            return self.flush(parameters);
        }
        if !instance.handler.has_undelivered() {
            return Ok(());
        }
        match self.prepared.as_mut() {
            Some(prepared) => prepared.flush(instance, true),
            None => flush_inactive(instance, parameters),
        }
    }

    /// The timing read on the owning thread; no native call. A latency the plugin announced with
    /// `kLatencyChanged` is valid once it activates again (VST3 asks the host to deactivate and
    /// activate it), so it is pending until then.
    pub(crate) fn timing(&self) -> Result<PluginTiming, Vst3Error> {
        let flags = self.instance()?.handler.restart_flags();
        let prepared = self.prepared.as_ref().ok_or(Vst3Error::NotPrepared)?;
        let mut timing = PluginTiming::new(prepared.latency, prepared.tail);
        timing.restart_required = flags & RESTART_REQUIRED != 0;
        timing.latency_changed = flags & RestartFlags_::kLatencyChanged != 0;
        Ok(timing)
    }

    /// Reads the prepared plugin's tail again, under the engine lock so not while it processes
    /// a block: VST3 has no notification for it.
    pub(crate) fn read_tail(&mut self) {
        if let (Some(prepared), Some(instance)) = (&mut self.prepared, &self.instance) {
            prepared.tail = tail(&instance.processor);
        }
    }
}

pub(crate) fn tail(processor: &ComPtr<IAudioProcessor>) -> Tail {
    // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
    match unsafe { processor.getTailSamples() } {
        samples if samples == kInfiniteTail => Tail::Infinite,
        samples => Tail::Samples(samples),
    }
}

/// The processing setup of a flush while unprepared. No audio is processed.
const FLUSH_SETUP: (f64, i32) = (48_000.0, 512);

/// Storage for one silent frame on every one of `buses`: none is active, so each has its own.
fn silent_frame(
    mut buses: Vec<AudioBusInfo>,
    format: SampleFormat,
) -> Result<AudioBuffers, Vst3Error> {
    for bus in &mut buses {
        bus.active = Some(false);
    }
    AudioBuffers::new(&buses, format, 1)
}

/// Delivers pending edits to an unprepared plugin: activated on its current buses for one process
/// call with a silent frame, then deactivated. Plugins that read no edits from a call without audio
/// have them too.
fn flush_inactive(instance: &Instance, parameters: &ParameterCache) -> Result<(), Vst3Error> {
    let limit = plughost_core::MAX_BLOCK_EVENTS;
    let changes = ComWrapper::new(ParameterChanges::new(limit, limit)?);
    let output_changes = ComWrapper::new(ParameterChanges::latest(limit)?);
    let events = ComWrapper::new(EventList::new(limit)?);
    let output_events = ComWrapper::new(OutputEventList::new()?);
    let processor = &instance.processor;
    let (sample_rate, max_block_size) = FLUSH_SETUP;
    let mut setup = ProcessSetup {
        processMode: int32(ProcessModes_::kOffline),
        symbolicSampleSize: int32(SymbolicSampleSizes_::kSample32),
        maxSamplesPerBlock: max_block_size,
        sampleRate: sample_rate,
    };
    // SAFETY: a ComPtr keeps the interface alive, and `setup` is a local.
    let result = unsafe { processor.setupProcessing(&mut setup) };
    if result != kResultOk {
        return Err(Vst3Error::SetupRejected(result));
    }
    let mut buffers = silent_frame(instance.audio_buses()?, SampleFormat::F32)?;
    buffers.bind::<f32>(&[], &mut [], 0..1)?;
    let (inputs, outputs) = buffers.raw();
    let result = {
        let _call = crate::float_mode::PluginCall::enter();
        // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
        let result = unsafe { instance.component.setActive(1) };
        if result == kResultOk {
            activated(processor);
        }
        result
    };
    if result != kResultOk {
        return Err(Vst3Error::Activate(result));
    }
    let mut sent = Vec::with_capacity(limit);
    let taken = instance.handler.copy_pending(&mut sent, true);
    for &(id, value) in &sent {
        changes.push(id, 0, value);
    }
    let mut context = process_context(sample_rate, 0);
    let mut data = ProcessData {
        processMode: setup.processMode,
        symbolicSampleSize: setup.symbolicSampleSize,
        numSamples: 1,
        numInputs: inputs.len() as i32,
        numOutputs: outputs.len() as i32,
        inputs: nullable(inputs),
        outputs: nullable(outputs),
        inputParameterChanges: ParameterChanges::ptr(&changes),
        outputParameterChanges: ParameterChanges::ptr(&output_changes),
        inputEvents: EventList::ptr(&events),
        outputEvents: OutputEventList::ptr(&output_events),
        processContext: &mut context,
    };
    let result = {
        let _call = crate::float_mode::PluginCall::enter();
        // SAFETY: ComPtrs keep the interfaces alive; `data` points to locals and to buffers and
        // lists that outlive the call.
        unsafe {
            let result = processor.process(&mut data);
            processor.setProcessing(0);
            instance.component.setActive(0);
            result
        }
    };
    output_changes.each_last_value(|id, value| {
        if let Some(index) = parameters.index(u64::from(id)) {
            parameters.hand_to_controller(index, value, true);
        }
    });
    if result != kResultOk {
        return Err(Vst3Error::Process(result));
    }
    instance.handler.settle_delivered(&sent, taken, true);
    Ok(())
}

/// Starts processing an activated plugin and returns its latency. The SDK's call sequence reads
/// the latency after every `setActive(true)` and before the first process call, which may be a
/// parameter flush.
fn activated(processor: &ComPtr<IAudioProcessor>) -> u32 {
    // SAFETY: ComPtrs keep the interface alive, and the calls take plain values.
    unsafe {
        let latency = processor.getLatencySamples();
        // Plugins without a processing state return kNotImplemented, which is not an error.
        processor.setProcessing(1);
        latency
    }
}

fn main_layout(buses: &[AudioBusInfo], direction: AudioDirection) -> Layout {
    buses
        .iter()
        .find(|bus| {
            bus.direction == direction
                && bus.role == plughost_core::AudioBusRole::Main
                && bus.active == Some(true)
        })
        .and_then(|bus| bus.layout)
        .unwrap_or(Layout::None)
}

/// Processes a plugin on a thread other than the one that owns it, for example while its editor
/// runs on the main thread. Calls wait for any other processor call on the same plugin. Once the
/// plugin is dropped, calls fail with `FailureKind::Closed`.
///
/// A block is one native process call. Its events go to the event input as notes and, through
/// the controller's MIDI mapping, as parameter changes; MIDI messages without an assignment are
/// dropped, or, with MIDI learn enabled (see [`BlockProcessor::set_midi_learn`]), queued for the
/// controller's MIDI learn.
///
/// [`BlockProcessor::set_midi_learn`]: crate::BlockProcessor::set_midi_learn
#[derive(Clone)]
pub struct Processor {
    engine: Shared,
}

impl std::fmt::Debug for Processor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Processor")
            .field("engine", &Arc::as_ptr(&self.engine))
            .finish_non_exhaustive()
    }
}

impl Processor {
    pub(crate) fn new(engine: &Shared) -> Processor {
        Processor {
            engine: Arc::clone(engine),
        }
    }

    /// Processes one block. Channels are flattened in native active-bus order.
    pub(crate) fn process<S: Sample>(
        &self,
        context: &plughost_core::BlockContext,
        input: &[&[S]],
        output: &mut [&mut [S]],
        changes: &[ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), Vst3Error> {
        lock(&self.engine).process(context, input, output, changes, events, produced)
    }

    pub(crate) fn mpe_zones(&self) -> Vec<[CarriedZone; 2]> {
        let engine = lock(&self.engine);
        match engine
            .prepared
            .as_ref()
            .and_then(|prepared| prepared.mpe.as_ref())
        {
            Some(mpe) => mpe.zones(),
            None => engine.mpe_zones.clone(),
        }
    }

    pub(crate) fn set_mpe_zones(&self, zones: &[[CarriedZone; 2]]) {
        let mut engine = lock(&self.engine);
        engine.mpe_zones = zones.to_vec();
        if let Some(mpe) = engine
            .prepared
            .as_mut()
            .and_then(|prepared| prepared.mpe.as_mut())
        {
            mpe.set_zones(zones);
        }
    }
}

#[derive(Clone, Copy)]
enum NativeInput {
    Note(Event),
    /// A note expression value without an ID, for the notes on this channel and key.
    KeyExpression(Event, i16, i16),
    Parameter(ParamID, i32, f64),
    /// A MIDI controller the MIDI mapping does not assign: event bus, channel and VST3
    /// controller number.
    Unassigned(u8, u8, u8),
}

const NOTE_ON: u32 = uint32(EventTypes_::kNoteOnEvent);
const NOTE_OFF: u32 = uint32(EventTypes_::kNoteOffEvent);

fn scratch<T>(limit: usize) -> Result<Vec<T>, Vst3Error> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(limit)
        .map_err(|_| Vst3Error::EventStorage)?;
    Ok(values)
}

impl Prepared {
    /// Switches to a list the owning thread read again after the controller changed it.
    pub(crate) fn set_parameters(&mut self, parameters: &Arc<ParameterCache>) {
        self.held = vec![UNKNOWN; parameters.len()];
        self.queued.clear();
        self.parameters = Arc::clone(parameters);
    }

    /// The processor's values changed in a way the host did not send (restored state).
    pub(crate) fn forget_held_values(&mut self) {
        self.held.fill(UNKNOWN);
    }

    /// Takes the controller's values, read at `generation`, as the processor's: a first point
    /// after the start of a block then holds them until it instead of ramping from wherever the
    /// plugin is. `values` follow the cached parameter list and were read after the controller
    /// took the values handed to it: a parameter with a value handed since then, by a block that
    /// ran while they were read, keeps the newer value that block left.
    pub(crate) fn seed_held_values(&mut self, values: &[f64], generation: u32) {
        if values.len() != self.held.len() {
            return;
        }
        for (index, (held, &value)) in self.held.iter_mut().zip(values).enumerate() {
            if self.parameters.handed(index) {
                continue;
            }
            *held = Held {
                value,
                block: -1,
                offset: 0,
                queue: None,
            };
        }
        self.values_generation = generation;
    }

    /// Validates every automation point before the block consumes pending edits.
    fn stage_automation(&mut self, changes: &[ParameterChange]) -> Result<(), Vst3Error> {
        self.automation.clear();
        for change in changes {
            let index = self.parameters.index(change.id).ok_or(Vst3Error::Input(
                plughost_core::InputError::UnknownParameter { id: change.id },
            ))?;
            let value = self
                .parameters
                .info(index)
                .change_value(change)
                .map_err(Vst3Error::Input)?;
            self.automation.push((index, change.offset as i32, value));
        }
        Ok(())
    }

    /// Clears the queues and sends the controller's pending edits at the start of the block, or in
    /// a call without `audio`, keeping them queued until it succeeds ([`Prepared::delivered`]).
    fn begin(&mut self, handler: &ComponentHandler, changes: &mut ParameterInput<'_>, audio: bool) {
        for index in self.queued.drain(..) {
            self.held[index].queue = None;
        }
        self.output_changes.clear();
        self.events.clear();
        let generation = handler.values_generation();
        if generation != self.values_generation {
            self.values_generation = generation;
            self.forget_held_values();
        }
        let mut sent = std::mem::take(&mut self.sent);
        self.taken = handler.copy_pending(&mut sent, audio);
        for &(id, value) in &sent {
            let queue = changes.push(id, 0, value);
            if let Some(index) = self.parameters.index(u64::from(id)) {
                if self.held[index].queue.is_none() && queue.is_some() {
                    self.queued.push(index);
                }
                self.held[index] = Held {
                    value,
                    block: self.position,
                    offset: 0,
                    queue,
                };
            }
        }
        self.sent = sent;
    }

    /// Sends the waiting edits with a call of their own: every one with one silent frame, or, unless
    /// `audio`, those no call has carried yet without audio. The position stays, since the frame is
    /// not one of the stream's.
    fn flush(&mut self, instance: &Instance, audio: bool) -> Result<(), Vst3Error> {
        {
            let changes = self.changes.clone();
            let mut input = changes.begin_input();
            self.begin(&instance.handler, &mut input, audio);
        }
        let result = if audio {
            match self.config.sample_format {
                SampleFormat::F64 => self.silence.bind::<f64>(&[], &mut [], 0..1)?,
                _ => self.silence.bind::<f32>(&[], &mut [], 0..1)?,
            }
            std::mem::swap(&mut self.buffers, &mut self.silence);
            let result = call_process(instance, self, &plughost_core::BlockContext::new(1));
            std::mem::swap(&mut self.buffers, &mut self.silence);
            self.silence.clear();
            result
        } else {
            call_process(instance, self, &plughost_core::BlockContext::new(0))
        };
        if !audio {
            // Plugins built on DPF report their values from the first call after a restored state,
            // whether or not they read the edits it carries. A value reported for one of those
            // edits may be the one before it, so the edit stands until a call with audio.
            let sent = &self.sent;
            self.output_changes
                .drop_points(|id| sent.iter().any(|&(edited, _)| edited == id));
        }
        self.take_outputs(&instance.handler);
        if result != kResultOk {
            return Err(Vst3Error::Process(result));
        }
        self.delivered(&instance.handler, audio);
        self.output_changes
            .each_last_value(|id, _| instance.handler.forget_flushed(id));
        Ok(())
    }

    /// Settles the controller's edits the call delivered, once it succeeded.
    fn delivered(&self, handler: &ComponentHandler, audio: bool) {
        handler.settle_delivered(&self.sent, self.taken, audio);
    }

    /// Queues the staged automation and inputs in offset order; automation goes first at equal
    /// offsets. Controllers the MIDI mapping does not assign go to `learn`, which queues them
    /// while enabled.
    fn push_inputs(&mut self, changes: &mut ParameterInput<'_>, learn: Option<&LiveControllers>) {
        let mut staged = (0, 0);
        for input in 0..self.inputs.len() {
            let (event_offset, event) = self.inputs[input];
            self.push_automation(changes, &mut staged, Some(event_offset));
            match event {
                NativeInput::Note(note) => self.push_note(note),
                NativeInput::KeyExpression(expression, channel, pitch) => {
                    for id in self.notes.ids(expression.busIndex, channel, pitch) {
                        // SAFETY: `native` built this event as a note expression value.
                        let mut value = unsafe { expression.__field0.noteExpressionValue };
                        value.noteId = id;
                        self.events.push(Event {
                            __field0: Event__type0 {
                                noteExpressionValue: value,
                            },
                            ..expression
                        });
                    }
                }
                NativeInput::Parameter(id, offset, value) => {
                    match self.parameters.index(u64::from(id)) {
                        Some(index) => self.push_point(changes, index, offset, value),
                        None => {
                            changes.push(id, offset, value);
                        }
                    }
                }
                NativeInput::Unassigned(bus, channel, controller) => {
                    if let Some(learn) = learn {
                        learn.push(bus, channel, controller);
                    }
                }
            }
        }
        self.inputs.clear();
        if let Some(mpe) = &mut self.mpe {
            mpe.commit();
        }
        self.push_automation(changes, &mut staged, None);
    }

    /// Queues the staged points and segments from `staged`, the next of each, up to offset
    /// `until`, in offset order; a point goes before a segment that starts at its offset.
    fn push_automation(
        &mut self,
        changes: &mut ParameterInput<'_>,
        staged: &mut (usize, usize),
        until: Option<usize>,
    ) {
        let within = |offset: i32| until.is_none_or(|until| offset as usize <= until);
        loop {
            let point = self.automation.get(staged.0).copied();
            let segment = self.segments.get(staged.1).copied();
            match (point, segment) {
                (Some((index, offset, value)), segment)
                    if within(offset) && segment.is_none_or(|(_, first, ..)| offset <= first) =>
                {
                    self.push_point(changes, index, offset, value);
                    staged.0 += 1;
                }
                (_, Some((index, first, last, from, to))) if within(first) => {
                    self.push_segment(changes, index, first, last, from, to);
                    staged.1 += 1;
                }
                _ => break,
            }
        }
    }

    /// Translates the inputs once and counts their expansion on a copy of the tracked notes,
    /// so a block that does not fit is refused before it changes anything, and counts the MIDI
    /// system messages, which VST3 has no event for, and the packets that reach the plugin in no
    /// form. SysEx pointers remain valid through this process call; staged inputs are
    /// overwritten before every use.
    fn stage_inputs(&mut self, events: &plughost_core::Events) -> usize {
        self.inputs.clear();
        self.packet_sysex.clear();
        self.undelivered_system = 0;
        self.undelivered_ump = 0;
        if let Some(mpe) = &mut self.mpe {
            mpe.begin();
        }
        if events.is_empty() {
            return 0;
        }
        self.counted.copy_from(&self.notes);
        let mut count = 0;
        let mut expanded = std::mem::take(&mut self.expanded);
        for event in events {
            match event.data {
                EventData::Midi([0xF0..=0xFF, _, _]) => self.undelivered_system += 1,
                EventData::Ump(words) => {
                    if !self.stage_packet(&event, words, &mut count) {
                        self.undelivered_ump += 1;
                    }
                }
                _ => {
                    self.stage_event(&event, &mut count, &mut expanded);
                }
            }
        }
        self.expanded = expanded;
        count
    }

    /// Stages one event, or the events MPE makes of it, and returns whether it reaches the
    /// plugin.
    fn stage_event(
        &mut self,
        event: &plughost_core::Event<'_>,
        count: &mut usize,
        expanded: &mut Vec<plughost_core::Event<'static>>,
    ) -> bool {
        expanded.clear();
        let converted = self
            .mpe
            .as_mut()
            .is_some_and(|mpe| mpe.convert(event, expanded));
        if !converted {
            return self.stage(event, count);
        }
        for event in expanded.iter() {
            self.stage(event, count);
        }
        true
    }

    /// Stages a Universal MIDI Packet and returns whether it reaches the plugin. VST3 has no
    /// packets, and only those of group 0 are translated. A per-note message becomes its note
    /// event or expression, a note on with an ID of its own; a controller, pitch bend or channel
    /// pressure the MIDI mapping assigns, or a registered or assignable controller
    /// `IMidiMapping2` assigns, becomes a change of its parameter at the full 32 bits of its
    /// value; anything else becomes the MIDI 1.0 messages it translates to, which go on as MIDI
    /// does, save the system messages VST3 has no event for. MPE reads none of them: it is a
    /// MIDI 1.0 convention, and MIDI 2.0 addresses each note itself.
    fn stage_packet(
        &mut self,
        event: &plughost_core::Event<'_>,
        words: [u32; 4],
        count: &mut usize,
    ) -> bool {
        if ump_group(&words) != 0 {
            return false;
        }
        let (offset, port) = (event.offset, event.port);
        if let Some(mut data) = to_note_event(&words) {
            if let EventData::NoteOn(note) = &mut data {
                *note = note.with_id(self.packet_note_id());
            }
            return self.stage(
                &plughost_core::Event::new(offset, data).on_port(port),
                count,
            );
        }
        if let Some(native) = self.assigned(&words, offset, port) {
            self.stage_native(offset, native, count);
            return true;
        }
        let mut delivered = false;
        to_midi1(&words, |message| {
            delivered |= match message {
                Midi1::Message([0xF0..=0xFF, _, _]) => false,
                Midi1::Message(bytes) => {
                    let midi = plughost_core::Event::midi(offset, bytes).on_port(port);
                    self.stage(&midi, count)
                }
                Midi1::SysEx(bytes) => self.stage_packet_sysex(offset, port, bytes, count),
            };
        });
        delivered
    }

    /// The ID of the next note on a packet brings. They count down from [`MAX_NOTE_ID`], away
    /// from the IDs MPE gives, which count up from 1, as applications' IDs commonly do.
    fn packet_note_id(&mut self) -> u32 {
        let id = self.packet_note_id;
        self.packet_note_id = if id <= 1 { MAX_NOTE_ID } else { id - 1 };
        id
    }

    /// The change of the parameter the MIDI mappings assign a MIDI 2.0 controller, pitch bend,
    /// channel pressure, or registered or assignable controller to, at the full 32 bits of its
    /// value.
    fn assigned(&self, words: &[u32; 4], offset: usize, port: usize) -> Option<NativeInput> {
        if words[0] >> 28 != MIDI2_VOICE {
            return None;
        }
        let [_, status, first, second] = words[0].to_be_bytes();
        let (bus, channel) = (port as u8, status & 0x0F);
        let mapped = |controller: u8| {
            self.midi_assignments
                .get(&(bus, channel, controller))
                .map(|assignment| assignment.id)
        };
        let id = match status >> 4 {
            CONTROL_CHANGE => mapped(first & 0x7F)?,
            PITCH_BEND => mapped(kPitchBend as u8)?,
            CHANNEL_PRESSURE => mapped(kAfterTouch as u8)?,
            kind @ (REGISTERED_CONTROLLER | ASSIGNABLE_CONTROLLER) => {
                *self.midi2_assignments.get(&Midi2Controller {
                    bus,
                    channel,
                    registered: kind == REGISTERED_CONTROLLER,
                    bank: first & 0x7F,
                    index: second & 0x7F,
                })?
            }
            _ => return None,
        };
        let value = f64::from(words[1]) / f64::from(u32::MAX);
        Some(NativeInput::Parameter(id, offset as i32, value))
    }

    /// Stages the system exclusive message `bytes` a packet translates to, copied into the room
    /// the block keeps for them, and returns whether it reaches the plugin.
    fn stage_packet_sysex(
        &mut self,
        offset: usize,
        port: usize,
        bytes: &[u8],
        count: &mut usize,
    ) -> bool {
        let start = self.packet_sysex.len();
        if bytes.len() > self.packet_sysex.capacity() - start {
            return false;
        }
        self.packet_sysex.extend_from_slice(bytes);
        let sysex =
            plughost_core::Event::new(offset, EventData::SysEx(&self.packet_sysex[start..]))
                .on_port(port);
        let Some(native) = self.translate(&sysex) else {
            return false;
        };
        self.stage_native(offset, native, count);
        true
    }

    /// Stages one event, counting the native events it becomes in `count`, and returns whether
    /// it has a native form.
    fn stage(&mut self, event: &plughost_core::Event<'_>, count: &mut usize) -> bool {
        let Some(native) = self.translate(event) else {
            return false;
        };
        self.stage_native(event.offset, native, count);
        true
    }

    /// Stages a native event at `offset`, counting the native events it becomes in `count`;
    /// past the room for staged inputs, it counts more than a block holds instead.
    fn stage_native(&mut self, offset: usize, native: NativeInput, count: &mut usize) {
        if self.inputs.len() == self.inputs.capacity() {
            *count = (*count).max(self.events.limit() + 1);
            return;
        }
        self.inputs.push((offset, native));
        match native {
            NativeInput::Note(note) => match u32::from(note.r#type) {
                NOTE_ON => {
                    // SAFETY: `native` built this event with this type, so this union field is
                    // the one set.
                    let on = unsafe { note.__field0.noteOn };
                    self.counted
                        .note_on(note.busIndex, on.channel, on.pitch, on.noteId);
                    *count += 1;
                }
                NOTE_OFF => {
                    // SAFETY: `native` built this event with this type, so this union field is
                    // the one set.
                    let off = unsafe { note.__field0.noteOff };
                    self.counted.note_off(
                        note.busIndex,
                        off.channel,
                        off.pitch,
                        off.noteId,
                        |_| *count += 1,
                    );
                }
                _ => *count += 1,
            },
            NativeInput::KeyExpression(expression, channel, pitch) => {
                *count += self
                    .counted
                    .ids(expression.busIndex, channel, pitch)
                    .count();
            }
            NativeInput::Parameter(..) | NativeInput::Unassigned(..) => {}
        }
    }

    /// Queues a note event, following the notes it starts and ends. A note off without an ID
    /// ends each note on its key by that note's ID.
    fn push_note(&mut self, event: Event) {
        let (notes, events) = (&mut self.notes, &self.events);
        match u32::from(event.r#type) {
            NOTE_ON => {
                // SAFETY: the event was built with this type, so this union field is the one set.
                let on = unsafe { event.__field0.noteOn };
                notes.note_on(event.busIndex, on.channel, on.pitch, on.noteId);
                events.push(event);
            }
            NOTE_OFF => {
                // SAFETY: the event was built with this type, so this union field is the one set.
                let off = unsafe { event.__field0.noteOff };
                notes.note_off(event.busIndex, off.channel, off.pitch, off.noteId, |id| {
                    events.push(Event {
                        __field0: Event__type0 {
                            noteOff: NoteOffEvent { noteId: id, ..off },
                        },
                        ..event
                    });
                });
            }
            _ => events.push(event),
        }
    }

    /// Queues a point that holds from `offset` on. VST3 plugins may ramp between points, so a
    /// point after the start of the block is preceded by one that holds the previous value.
    fn push_point(
        &mut self,
        changes: &mut ParameterInput<'_>,
        index: usize,
        offset: i32,
        value: f64,
    ) {
        self.push_segment(changes, index, offset, offset, value, value);
    }

    /// Queues a segment from `from` at offset `first` to `to` at `last`, which the plugin
    /// interpolates between, as [`Held::segment`] places its points.
    fn push_segment(
        &mut self,
        changes: &mut ParameterInput<'_>,
        index: usize,
        first: i32,
        last: i32,
        from: f64,
        to: f64,
    ) {
        let id = self.parameters.native_id(index);
        let held = self.held[index];
        let queue = held.queue.or_else(|| {
            let queue = changes.slot(id);
            if queue.is_some() {
                self.queued.push(index);
            }
            queue
        });
        // A segment queues its end as it starts; an input inside it, such as a mapped
        // controller, leaves the value the queue ends with.
        let ended_later = held.block == self.position && held.offset > last;
        if let Some(queue) = queue {
            for (offset, value) in held
                .segment(self.position, first, last, from, to)
                .into_iter()
                .flatten()
            {
                changes.push_at(queue, offset, value);
            }
        }
        if ended_later {
            self.held[index].queue = queue;
            return;
        }
        self.held[index] = Held {
            value: to,
            block: self.position,
            offset: last,
            queue,
        };
        self.parameters.hand_to_controller(index, to, false);
    }

    /// Hands the processor's output parameter values to the controller and counts output events
    /// that have no MIDI form.
    fn take_outputs(&mut self, handler: &ComponentHandler) {
        let (parameters, held) = (&self.parameters, &mut self.held);
        self.output_changes.each_last_value(|id, value| {
            if let Some(index) = parameters.index(u64::from(id)) {
                held[index].value = value;
                parameters.hand_to_controller(index, value, true);
            }
        });
        handler
            .undelivered
            .add_unconvertible(self.output_events.take_unconvertible());
    }

    /// The native form of a validated event on an active port. A controller-only port passes
    /// controllers alone, since it has no bus to carry notes or data.
    fn translate(&self, event: &plughost_core::Event) -> Option<NativeInput> {
        let native = self.native(event)?;
        (event.port < self.event_buses
            || matches!(
                native,
                NativeInput::Parameter(..) | NativeInput::Unassigned(..)
            ))
        .then_some(native)
    }

    /// The native form of an event. System exclusive data points into `event`, which outlives
    /// the process call. Notes keep their IDs; an expression other than pressure reaches a note
    /// by its ID alone, so one without an ID goes to the notes on its key that have one.
    fn native(&self, event: &plughost_core::Event) -> Option<NativeInput> {
        let native = |kind, body| {
            Some(NativeInput::Note(note_event(
                event.offset as i32,
                event.port as i32,
                kind,
                body,
            )))
        };
        let id = |id: Option<u32>| id.map_or(-1, |id| id as i32);
        let note_on = |channel: u8, key: u8, velocity: f32, id: i32| {
            native(
                EventTypes_::kNoteOnEvent,
                Event__type0 {
                    noteOn: NoteOnEvent {
                        channel: i16::from(channel),
                        pitch: i16::from(key),
                        tuning: 0.0,
                        velocity,
                        length: 0,
                        noteId: id,
                    },
                },
            )
        };
        let note_off = |channel: u8, key: u8, velocity: f32, id: i32| {
            native(
                EventTypes_::kNoteOffEvent,
                Event__type0 {
                    noteOff: NoteOffEvent {
                        channel: i16::from(channel),
                        pitch: i16::from(key),
                        velocity,
                        noteId: id,
                        tuning: 0.0,
                    },
                },
            )
        };
        let poly_pressure = |channel: u8, key: u8, pressure: f32, id: i32| {
            native(
                EventTypes_::kPolyPressureEvent,
                Event__type0 {
                    polyPressure: PolyPressureEvent {
                        channel: i16::from(channel),
                        pitch: i16::from(key),
                        pressure,
                        noteId: id,
                    },
                },
            )
        };
        match &event.data {
            EventData::SysEx(bytes) => {
                return native(
                    EventTypes_::kDataEvent,
                    Event__type0 {
                        data: DataEvent {
                            size: bytes.len() as u32,
                            r#type: uint32(DataTypes_::kMidiSysEx),
                            bytes: bytes.as_ptr(),
                        },
                    },
                );
            }
            EventData::NoteOn(note) => {
                return note_on(note.channel, note.key, note.velocity as f32, id(note.id));
            }
            EventData::NoteOff(note) => {
                return note_off(note.channel, note.key, note.velocity as f32, id(note.id));
            }
            // VST3 has no choke: the note ends as with a note off of no release velocity.
            EventData::Choke(note) => return note_off(note.channel, note.key, 0.0, id(note.id)),
            EventData::Expression(expression) if expression.kind == ExpressionKind::Pressure => {
                let (channel, key) = (expression.channel, expression.key);
                return poly_pressure(channel, key, expression.value as f32, id(expression.id));
            }
            EventData::Expression(expression) => {
                let value = note_event(
                    event.offset as i32,
                    event.port as i32,
                    EventTypes_::kNoteExpressionValueEvent,
                    Event__type0 {
                        noteExpressionValue: NoteExpressionValueEvent {
                            typeId: note_expression::type_id(expression.kind)?,
                            noteId: id(expression.id),
                            value: match expression.kind {
                                ExpressionKind::Custom(type_id) => {
                                    self.expression_ranges.normalized(
                                        event.port,
                                        expression.channel,
                                        type_id,
                                        expression.value,
                                    )
                                }
                                kind => note_expression::normalized(kind, expression.value),
                            },
                        },
                    },
                );
                return Some(match expression.id {
                    Some(_) => NativeInput::Note(value),
                    None => NativeInput::KeyExpression(
                        value,
                        i16::from(expression.channel),
                        i16::from(expression.key),
                    ),
                });
            }
            _ => {}
        }
        let (channel, controller, value) = match event.message() {
            Some(Message::NoteOn {
                channel,
                key,
                velocity,
            }) => return note_on(channel, key, f32::from(velocity) / 127.0, -1),
            Some(Message::NoteOff {
                channel,
                key,
                velocity,
            }) => return note_off(channel, key, f32::from(velocity) / 127.0, -1),
            Some(Message::PolyPressure {
                channel,
                key,
                pressure,
            }) => return poly_pressure(channel, key, f32::from(pressure) / 127.0, -1),
            Some(Message::ControlChange {
                channel,
                controller,
                value,
            }) => (channel, controller, u16::from(value)),
            Some(Message::ChannelPressure { channel, pressure }) => {
                (channel, kAfterTouch as u8, u16::from(pressure))
            }
            Some(Message::PitchBend { channel, value }) => (channel, kPitchBend as u8, value),
            Some(Message::ProgramChange { channel, program }) => {
                (channel, kCtrlProgramChange as u8, u16::from(program))
            }
            Some(_) | None => return None,
        };
        let bus = event.port as u8;
        Some(
            match self.midi_assignments.get(&(bus, channel, controller)) {
                Some(assignment) => {
                    let normalized = (f64::from(value) / assignment.full_scale).clamp(0.0, 1.0);
                    NativeInput::Parameter(assignment.id, event.offset as i32, normalized)
                }
                // A program change, numbered `kCountCtrlNumber`, is beyond the controller numbers
                // a controller takes as input.
                None if i32::from(controller) < int32(kCountCtrlNumber) => {
                    NativeInput::Unassigned(bus, channel, controller)
                }
                None => return None,
            },
        )
    }
}

fn note_event(offset: i32, bus: i32, kind: EventTypes, body: Event__type0) -> Event {
    Event {
        busIndex: bus,
        sampleOffset: offset,
        ppqPosition: 0.0,
        flags: 0,
        r#type: kind as u16,
        __field0: body,
    }
}

/// The VST3 processing mode, or `None` for a mode VST3 does not have.
fn process_mode(mode: ProcessMode) -> Option<i32> {
    match mode {
        ProcessMode::Offline => Some(int32(ProcessModes_::kOffline)),
        ProcessMode::Realtime => Some(int32(ProcessModes_::kRealtime)),
        _ => None,
    }
}

fn symbolic_sample_size(format: SampleFormat) -> i32 {
    match format {
        SampleFormat::F32 => int32(SymbolicSampleSizes_::kSample32),
        SampleFormat::F64 => int32(SymbolicSampleSizes_::kSample64),
        // No VST3 sample size; preparing fails with it, in `canProcessSampleSize` or in
        // `AudioBuffers::new`.
        _ => -1,
    }
}

/// Context present for every process call, including an inactive parameter flush.
fn process_context(sample_rate: f64, position: i64) -> ProcessContext {
    // SAFETY: ProcessContext is plain C data. Only the populated fields are marked valid.
    let mut context: ProcessContext = unsafe { std::mem::zeroed() };
    context.state = uint32(StatesAndFlags_::kContTimeValid);
    context.sampleRate = sample_rate;
    context.continousTimeSamples = position;
    context
}

/// The native form of `buses`, null for none.
fn nullable(buses: &mut [AudioBusBuffers]) -> *mut AudioBusBuffers {
    if buses.is_empty() {
        std::ptr::null_mut()
    } else {
        buses.as_mut_ptr()
    }
}

fn call_process(
    instance: &Instance,
    prepared: &mut Prepared,
    block: &plughost_core::BlockContext,
) -> i32 {
    let config = &prepared.config;
    let mut context = process_context(config.sample_rate, prepared.position);
    if let Some(transport) = block.transport {
        context.projectTimeSamples = transport.sample_position;
        if transport.playing {
            context.state |= uint32(StatesAndFlags_::kPlaying);
        }
        if let Some(tempo) = transport.tempo {
            context.tempo = tempo;
            context.state |= uint32(StatesAndFlags_::kTempoValid);
        }
        if let Some(beat) = transport.beat_position {
            context.projectTimeMusic = beat;
            context.state |= uint32(StatesAndFlags_::kProjectTimeMusicValid);
        }
        if let Some(bar) = transport.bar_position {
            context.barPositionMusic = bar.start;
            context.state |= uint32(StatesAndFlags_::kBarPositionValid);
        }
        if let Some(meter) = transport.time_signature {
            context.timeSigNumerator = i32::from(meter.numerator);
            context.timeSigDenominator = i32::from(meter.denominator);
            context.state |= uint32(StatesAndFlags_::kTimeSigValid);
        }
        if let Some(region) = transport.loop_region {
            context.cycleStartMusic = region.start;
            context.cycleEndMusic = region.end;
            context.state |= uint32(StatesAndFlags_::kCycleActive | StatesAndFlags_::kCycleValid);
        }
    }
    let (inputs, outputs) = if block.frames == 0 {
        (&mut [][..], &mut [][..])
    } else {
        prepared.buffers.raw()
    };
    let mut data = ProcessData {
        // Preparing refused modes VST3 does not have.
        processMode: process_mode(config.mode).unwrap_or_default(),
        symbolicSampleSize: symbolic_sample_size(config.sample_format),
        numSamples: block.frames as i32,
        numInputs: inputs.len() as i32,
        numOutputs: outputs.len() as i32,
        inputs: nullable(inputs),
        outputs: nullable(outputs),
        inputParameterChanges: ParameterChanges::ptr(&prepared.changes),
        outputParameterChanges: ParameterChanges::ptr(&prepared.output_changes),
        inputEvents: EventList::ptr(&prepared.events),
        outputEvents: OutputEventList::ptr(&prepared.output_events),
        // Always present: many plugins read the sample rate and time from it without checking.
        processContext: &mut context,
    };
    let _call = crate::float_mode::PluginCall::enter();
    // SAFETY: a ComPtr keeps the processor alive; `data` points to the prepared buffers, lists and
    // the local context, which outlive the call, and its counts match the arrays.
    unsafe { instance.processor.process(&mut data) }
}

impl BlockProcessor for Processor {
    fn take_refused_events(&self) -> u64 {
        lock(&self.engine)
            .prepared
            .as_ref()
            .map_or(0, |prepared| prepared.output_events.take_refused())
    }

    fn process_audio_f32(
        &self,
        context: &plughost_core::BlockContext,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        automation: &[plughost_core::ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), Error> {
        Ok(Processor::process(
            self, context, input, output, automation, events, produced,
        )?)
    }

    fn process_audio_f64(
        &self,
        context: &plughost_core::BlockContext,
        input: &[&[f64]],
        output: &mut [&mut [f64]],
        automation: &[plughost_core::ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), Error> {
        Ok(Processor::process(
            self, context, input, output, automation, events, produced,
        )?)
    }

    fn timing(&self) -> Result<PluginTiming, Error> {
        Ok(lock(&self.engine).timing()?)
    }

    /// The plugin asked to be prepared again (changed buses or a reload request).
    fn restart_required(&self) -> bool {
        lock(&self.engine)
            .instance()
            .is_ok_and(|instance| instance.handler.restart_flags() & RESTART_REQUIRED != 0)
    }

    fn defer_restart(&self, deferred: bool) {
        lock(&self.engine).restart_deferred = deferred;
    }

    /// VST3 plugins interpolate between the points of a parameter's queue.
    fn takes_ramps(&self) -> bool {
        true
    }

    fn stage_ramps(&self, ramps: &[plughost_core::render::AutomationRamp]) -> Result<(), Error> {
        Ok(lock(&self.engine).stage_ramps(ramps)?)
    }

    fn set_midi_learn(&self, enabled: bool) {
        if let Some(learn) = &lock(&self.engine).midi_learn {
            learn.set_enabled(enabled);
        }
    }

    fn set_mpe(&self, enabled: bool) {
        lock(&self.engine).set_mpe(enabled);
    }

    fn mpe_zones(&self) -> MpeZones {
        MpeZones(Processor::mpe_zones(self))
    }

    fn set_mpe_zones(&self, zones: &MpeZones) {
        Processor::set_mpe_zones(self, &zones.0);
    }
}
