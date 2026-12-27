use std::cell::RefCell;
use std::ffi::c_void;
mod audio;
mod hosted;
mod parameters;
mod programs;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use plughost_core::render::{Process, Tail};
use plughost_core::{
    HostIdentity, ParameterEvent, ParameterFlags, ParameterInfo, PluginFormat, PluginInfo,
    PluginState, PluginTiming, ProcessConfig, Sample,
};
use vst3::Steinberg::Vst::ParameterInfo_::ParameterFlags_;
use vst3::Steinberg::Vst::{
    IComponentTrait, IEditController, IEditControllerTrait, ParamID,
    ParameterInfo as Vst3ParameterInfo,
};
use vst3::Steinberg::{kNotImplemented, kResultOk};
use vst3::{ComPtr, ComWrapper};

use super::editor::Editor;
use super::engine::{Engine, Processor, Shared, lock};
use super::errors::Vst3Error;
use super::host::{
    AttributeList, ComponentHandler, HostApplication, MemoryStream, StateKind, stream_ptr,
    wide_string,
};
use super::instance::{
    Instance, midi_assignments, midi2_assignments, note_expression_ranges, physical_ui_mappings,
};
use super::midi_learn::MidiLearn;
use super::module::Module;
use super::parameter_cache::ParameterCache;
use super::preset::Preset;
use crate::AudioThread;
use crate::audio_thread::AudioCalls;
use crate::hosted::ResizeRequest;

/// One VST3 plugin instance hosted in this process.
///
/// Call every method on the thread that created the plugin; its controller and editor live there.
/// Processing can move to another thread with [`HostedPlugin::processor`]. Edits the plugin reports
/// from its editor, and edits made with [`HostedPlugin::set_parameter`], reach the processor with
/// the next process call, or with [`Plugin::flush`]. Values the processor reports, and automation
/// it received, reach the controller when this thread next reads it or calls
/// [`HostedPlugin::idle`].
///
/// [`HostedPlugin::processor`]: crate::HostedPlugin::processor
/// [`HostedPlugin::set_parameter`]: crate::HostedPlugin::set_parameter
/// [`HostedPlugin::idle`]: crate::HostedPlugin::idle
pub struct Plugin {
    info: PluginInfo,
    controller: ComPtr<IEditController>,
    handler: ComWrapper<ComponentHandler>,
    parameters: RefCell<Arc<ParameterCache>>,
    engine: Shared,
    /// The controller's MIDI learn, when it implements `IMidiLearn`.
    midi_learn: Option<MidiLearn>,
    audio: AudioCalls,
    editor: Option<Editor>,
    /// The scale the desktop draws at, for the views opened from now on.
    #[cfg(target_os = "linux")]
    editor_scale: Option<f64>,
    _host: ComWrapper<HostApplication>,
    /// Declared last: the module stays loaded until every pointer into it is released.
    _module: Rc<Module>,
}

impl std::fmt::Debug for Plugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plugin")
            .field("info", &self.info)
            .field("editor_open", &self.editor.is_some())
            .finish_non_exhaustive()
    }
}

impl Plugin {
    /// Creates and initializes an instance of the class with `class_id` from `module`.
    ///
    /// # Errors
    ///
    /// Fails for an invalid `identity`, a class the module does not list, and when the component
    /// or controller does not instantiate or initialize.
    pub fn new(
        module: &Rc<Module>,
        class_id: &str,
        identity: &HostIdentity,
    ) -> Result<Plugin, crate::Error> {
        identity.validate()?;
        let (cid, info) = module.find_class(class_id)?;
        let host = ComWrapper::new(HostApplication::new(identity.name.clone()));
        let instance = Instance::create(module, &cid, &host)?;
        let midi_learn = MidiLearn::new(&instance.controller);
        Ok(Plugin {
            info,
            controller: instance.controller.clone(),
            handler: instance.handler.clone(),
            parameters: RefCell::new(Arc::new(ParameterCache::read(&instance.controller))),
            engine: Arc::new(Mutex::new(Engine {
                instance: Some(Arc::new(instance)),
                prepared: None,
                restart_deferred: false,
                midi_learn: midi_learn.as_ref().map(|learn| Arc::clone(&learn.queue)),
                mpe: false,
                mpe_zones: Vec::new(),
            })),
            midi_learn,
            audio: AudioCalls::default(),
            editor: None,
            #[cfg(target_os = "linux")]
            editor_scale: None,
            _host: host,
            _module: Rc::clone(module),
        })
    }

    /// Hands the controller's current values to the prepared processing side; see
    /// [`super::engine::Prepared::seed_held_values`].
    pub(super) fn seed_held_values(&self) {
        // Values automation left on the processing side reach the controller first.
        self.sync_controller();
        let parameters = self.parameter_cache();
        let generation = self.handler.values_generation();
        let values: Vec<f64> = (0..parameters.len())
            // A value with no normalized form is unknown to the processing side, not 0.
            .map(|index| {
                self.controller_value(parameters.native_id(index))
                    .unwrap_or(f64::NAN)
            })
            .collect();
        if let Some(prepared) = &mut lock(&self.engine).prepared {
            prepared.seed_held_values(&values, generation);
        }
    }

    /// Stops processing and deactivates the plugin.
    pub fn unprepare(&mut self) {
        lock(&self.engine).unprepare();
    }

    /// The sample rate, block size, sample format and main bus layouts the plugin is prepared
    /// with, by [`HostedPlugin::prepare`] or [`HostedPlugin::prepare_audio`]; `None` before
    /// preparation.
    ///
    /// [`HostedPlugin::prepare`]: crate::HostedPlugin::prepare
    /// [`HostedPlugin::prepare_audio`]: crate::HostedPlugin::prepare_audio
    pub fn config(&self) -> Option<ProcessConfig> {
        lock(&self.engine)
            .prepared
            .as_ref()
            .map(|prepared| prepared.config)
    }

    /// A handle that processes this plugin from another thread.
    pub(crate) fn processor(&self) -> Processor {
        Processor::new(&self.engine)
    }

    /// Delivers edits that have not reached the processor yet, with a process call that carries
    /// no audio (`numSamples = 0`). The next block carries them again, for a plugin that reads no
    /// edits from such a call. An unprepared plugin is activated for a call with one silent frame.
    ///
    /// # Errors
    ///
    /// Fails when the plugin refuses the edits or the process call.
    pub fn flush(&mut self) -> Result<(), crate::Error> {
        Ok(self.flush_edits()?)
    }

    pub(super) fn flush_edits(&mut self) -> Result<(), Vst3Error> {
        self.deliver_edits()?;
        self.sync_controller();
        Ok(())
    }

    /// Makes the process call of [`Plugin::flush`]. VST3 calls `process` on the processing
    /// thread, so a prepared processor takes it on its audio thread; an unprepared one is
    /// activated for it on this thread, which owns activation.
    fn deliver_edits(&self) -> Result<(), Vst3Error> {
        let parameters = self.parameter_cache();
        if lock(&self.engine).prepared.is_none() {
            return lock(&self.engine).flush(&parameters);
        }
        let engine = Arc::clone(&self.engine);
        self.audio.run(move || lock(&engine).flush(&parameters))
    }

    /// Delivers the edits no process call with audio has carried with one of a silent frame. A
    /// realtime stream would sound it, so its next block takes them instead, unless none comes for
    /// two of the longest ones.
    fn deliver_edits_with_audio(&self) -> Result<(), Vst3Error> {
        let parameters = self.parameter_cache();
        let realtime = {
            let mut engine = lock(&self.engine);
            match &engine.prepared {
                Some(prepared) => engine.restart_deferred.then_some(prepared.config),
                None => return engine.flush_with_audio(&parameters),
            }
        };
        if let Some(config) = realtime {
            crate::audio_thread::wait_for_blocks(&config, || !self.handler.has_undelivered());
        }
        let engine = Arc::clone(&self.engine);
        self.audio
            .run(move || lock(&engine).flush_with_audio(&parameters))
    }

    /// The prepared plugin's timing, with the tail read again on this thread.
    pub(crate) fn timing(&self) -> Result<PluginTiming, Vst3Error> {
        if self.handler.has_pending() && lock(&self.engine).prepared.is_some() {
            self.deliver_edits()?;
        }
        let mut engine = lock(&self.engine);
        engine.read_tail();
        engine.timing()
    }

    /// The optional VST3 processor's requested context flags, queried on the owning thread
    /// during preparation. Unavailable caller time fields are never fabricated to satisfy them.
    ///
    /// # Errors
    ///
    /// Fails before the plugin is prepared.
    pub fn process_context_requirements(&self) -> Result<Option<u32>, crate::Error> {
        Ok(lock(&self.engine)
            .prepared
            .as_ref()
            .map(|prepared| prepared.context_requirements)
            .ok_or(Vst3Error::NotPrepared)?)
    }

    pub(crate) fn parameters(&self) -> Vec<ParameterInfo> {
        self.parameter_cache().infos().to_vec()
    }

    /// The controller's normalized value, clamped to `0..=1`, or `None` for an ID the plugin
    /// does not have or a value that is not finite. Some controllers show a restored or host-set
    /// value late; the processor's value is what [`HostedPlugin::save_state`] stores.
    ///
    /// [`HostedPlugin::save_state`]: crate::HostedPlugin::save_state
    pub(crate) fn parameter_value(&self, id: u64) -> Option<f64> {
        self.known_parameter_value(id).ok().flatten()
    }

    /// [`Self::parameter_value`], failing for an ID the plugin does not have.
    pub(crate) fn known_parameter_value(&self, id: u64) -> Result<Option<f64>, Vst3Error> {
        let parameters = self.parameter_cache();
        let index = parameters.index(id).ok_or(Vst3Error::Input(
            plughost_core::InputError::UnknownParameter { id },
        ))?;
        let native = parameters.native_id(index);
        self.sync_controller();
        Ok(self.controller_value(native))
    }

    /// The parameter the controller names for `function` with `IParameterFunctionName`, in its
    /// root unit, or `None` when it names none, does not implement the interface, or names an ID
    /// it does not list.
    pub(crate) fn parameter_for_function(
        &self,
        function: plughost_core::ParameterFunction,
    ) -> Option<u64> {
        use vst3::Steinberg::Vst::{
            IParameterFunctionName, IParameterFunctionNameTrait, kNoParamId, kRootUnitId,
        };
        let names = self.controller.cast::<IParameterFunctionName>()?;
        let name = std::ffi::CString::new(function.name()).ok()?;
        let mut id: ParamID = kNoParamId;
        // SAFETY: a ComPtr keeps the interface alive, `name` is NUL-terminated and outlives the
        // call, and `id` is a local the plugin fills in.
        let result =
            unsafe { names.getParameterIDFromFunctionName(kRootUnitId, name.as_ptr(), &mut id) };
        let id = u64::from(id);
        (result == kResultOk
            && id != u64::from(kNoParamId)
            && self.parameter_cache().index(id).is_some())
        .then_some(id)
    }

    /// The parameter the controller names, with `IRemapParamID`, in place of parameter `old` of
    /// the VST3 class `old_class`; `None` for a class of another format, an ID out of VST3's range,
    /// a controller without the interface, or a parameter it does not list.
    pub(crate) fn compatible_parameter(
        &self,
        old_class: &plughost_core::PluginId,
        old: u64,
    ) -> Option<u64> {
        use vst3::Steinberg::Vst::{IRemapParamID, IRemapParamIDTrait, kNoParamId};
        if old_class.format() != plughost_core::PluginFormat::Vst3 {
            return None;
        }
        let class = super::uid::from_string(old_class.class_id().as_str())?;
        let old = ParamID::try_from(old).ok()?;
        let remap = self.controller.cast::<IRemapParamID>()?;
        let mut id: ParamID = kNoParamId;
        // SAFETY: a ComPtr keeps the interface alive, `class` is a 16-byte ID that outlives the
        // call, and `id` is a local the plugin fills in.
        let result = unsafe { remap.getCompatibleParamID(&class, old, &mut id) };
        let id = u64::from(id);
        (result == kResultOk
            && id != u64::from(kNoParamId)
            && self.parameter_cache().index(id).is_some())
        .then_some(id)
    }

    /// The controller's value of `id`, clamped, or `None` when it has no normalized form.
    fn controller_value(&self, id: ParamID) -> Option<f64> {
        // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
        let value = unsafe { self.controller.getParamNormalized(id) };
        crate::parameter_values::normalized(value, 0.0, 1.0)
    }

    /// The cached parameter list, read again after the controller reported a change. A new list
    /// also replaces the processing thread's copy.
    fn parameter_cache(&self) -> Arc<ParameterCache> {
        if self.handler.take_parameters_changed() {
            let fresh = Arc::new(ParameterCache::read(&self.controller));
            if let Some(prepared) = &mut lock(&self.engine).prepared {
                prepared.set_parameters(&fresh);
            }
            // The processing thread no longer writes to the old list; deliver what it left.
            self.sync_controller();
            *self.parameters.borrow_mut() = fresh;
        }
        Arc::clone(&self.parameters.borrow())
    }

    /// Delivers the values the processing thread handed back to the controller, and tells the
    /// application about those the processor reported.
    fn sync_controller(&self) {
        let parameters = Arc::clone(&self.parameters.borrow());
        parameters.take_controller_values(|id, value, from_processor| {
            // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
            unsafe { self.controller.setParamNormalized(id, value) };
            if from_processor && plughost_core::internal::validate_normalized(value).is_ok() {
                self.handler.events.record(ParameterEvent::Value {
                    id: u64::from(id),
                    normalized: value,
                });
            }
        });
    }

    fn restore(&mut self, state: &PluginState, kind: StateKind) -> Result<(), Vst3Error> {
        state.validate().map_err(Vst3Error::Input)?;
        if state.id() != &self.info.id {
            return Err(Vst3Error::StateMismatch);
        }
        // Values the processing thread handed back predate the state and must not overwrite it.
        self.sync_controller();
        let component = MemoryStream::from_bytes(state.component(), kind);
        let result = {
            let mut engine = lock(&self.engine);
            let result = {
                let instance = engine.instance()?;
                instance.handler.take_pending();
                // SAFETY: a ComPtr keeps the interface alive, and the stream is this host's own,
                // alive across the call.
                unsafe { instance.component.setState(stream_ptr(&component)) }
            };
            if let Some(prepared) = &mut engine.prepared {
                prepared.forget_held_values();
            }
            result
        };
        if result != kResultOk {
            return Err(Vst3Error::SetState(result));
        }
        // A controller that is also the component still takes the component state here, as other
        // hosts do; some keep their controller-side values only through this call.
        component.rewind();
        // SAFETY: a ComPtr keeps the interface alive, and the stream is this host's own, alive
        // across the call.
        controller_result(unsafe { self.controller.setComponentState(stream_ptr(&component)) })?;
        // An empty controller state is not passed on: some controllers that write nothing refuse
        // to read nothing.
        if let Some(controller) = state.controller().filter(|state| !state.is_empty()) {
            let stream = MemoryStream::from_bytes(controller, kind);
            // SAFETY: a ComPtr keeps the interface alive, and the stream is this host's own, alive
            // across the call.
            controller_result(unsafe { self.controller.setState(stream_ptr(&stream)) })?;
        }
        self.seed_held_values();
        Ok(())
    }

    /// Restores a `.vstpreset` saved for this plugin class, telling the plugin it is a preset.
    ///
    /// # Errors
    ///
    /// Fails for a preset of another class or over the size limit, and when the plugin refuses
    /// its state.
    pub fn restore_preset(&mut self, preset: &Preset) -> Result<(), crate::Error> {
        if plughost_core::PluginId::new(PluginFormat::Vst3, preset.class_id.as_str())
            != self.info.id
        {
            return Err(Vst3Error::StateMismatch.into());
        }
        let controller = preset.controller.as_ref().map_or(0, Vec::len);
        if preset.component.len().saturating_add(controller) > plughost_core::MAX_STATE_BYTES {
            return Err(plughost_core::InputError::StateSize.into());
        }
        // The identity is the loaded plugin's: a preset holds none but its class ID.
        let state = PluginState::new(
            &self.info,
            preset.component.clone(),
            preset.controller.clone(),
        );
        Ok(self.restore(&state, StateKind::Preset)?)
    }

    /// Opens the plugin's editor in `parent`, a native view the caller owns (`NSView` on macOS,
    /// `HWND` on Windows), and returns its size. `resize` is called when the editor asks for a new
    /// size.
    ///
    /// # Safety
    ///
    /// `parent` must be a valid native view that stays alive until [`Plugin::close_editor`] or
    /// until the plugin is dropped.
    pub(crate) unsafe fn open_editor(
        &mut self,
        parent: *mut c_void,
        resize: ResizeRequest,
    ) -> Result<(u32, u32), Vst3Error> {
        self.close_editor();
        // SAFETY: the caller guarantees `parent` as `Editor::attach` requires.
        let (editor, size) = unsafe {
            Editor::attach(
                &self.controller,
                #[cfg(target_os = "linux")]
                self.editor_scale,
                parent,
                resize,
            )?
        };
        self.editor = Some(editor);
        Ok(size)
    }

    pub(crate) fn close_editor(&mut self) {
        self.editor = None;
    }

    /// Reads the ranges of the plugin's own note expressions and the gestures it maps again,
    /// after it reports that they changed.
    fn refresh_note_expressions(&mut self) {
        if !self.handler.take_note_expressions_changed() {
            return;
        }
        let buses = lock(&self.engine)
            .prepared
            .as_ref()
            .map(|prepared| prepared.event_buses);
        if let Some(buses) = buses {
            let ranges = note_expression_ranges(&self.controller, buses);
            let gestures = physical_ui_mappings(&self.controller, buses);
            if let Some(prepared) = &mut lock(&self.engine).prepared {
                prepared.expression_ranges = ranges;
                if let (Some(mpe), Some(gestures)) = (&mut prepared.mpe, gestures) {
                    mpe.set_gestures(gestures);
                }
            }
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        self.editor = None;
        let mut engine = lock(&self.engine);
        engine.unprepare();
        // Terminates the instance while its module is still loaded; processors still held on
        // other threads now fail with Vst3Error::Closed.
        engine.instance = None;
        drop(engine);
        // Releases what the terminated plugin left registered while its module is still loaded.
        #[cfg(target_os = "linux")]
        self._host.run_loop.clear();
    }
}

impl<S: Sample> Process<S> for Plugin {
    type Error = crate::Error;

    fn sample_rate(&self) -> f64 {
        self.config().map_or(0.0, |config| config.sample_rate)
    }

    fn max_block_size(&self) -> usize {
        self.config().map_or(0, |config| config.max_block_size)
    }

    fn input_channels(&self) -> usize {
        lock(&self.engine).prepared.as_ref().map_or(0, |prepared| {
            prepared
                .audio_buses
                .iter()
                .filter(|bus| {
                    bus.direction == plughost_core::AudioDirection::Input
                        && bus.active == Some(true)
                })
                .map(|bus| bus.channels as usize)
                .sum()
        })
    }

    fn output_channels(&self) -> usize {
        lock(&self.engine).prepared.as_ref().map_or(0, |prepared| {
            prepared
                .audio_buses
                .iter()
                .filter(|bus| {
                    bus.direction == plughost_core::AudioDirection::Output
                        && bus.active == Some(true)
                })
                .map(|bus| bus.channels as usize)
                .sum()
        })
    }

    fn latency(&self) -> Result<u32, crate::Error> {
        Ok(Plugin::timing(self)?.latency)
    }

    fn tail(&self) -> Result<Tail, crate::Error> {
        Ok(Plugin::timing(self)?.tail)
    }

    /// A latency the plugin announced is applied when it activates again, and many plugins delay
    /// by it at once, so a render does not start on the latency it was activated with.
    fn begin_render(&mut self) -> Result<(), crate::Error> {
        if lock(&self.engine).timing()?.latency_changed {
            return Err(plughost_core::RenderError::LatencyNotApplied.into());
        }
        Ok(())
    }

    fn set_mpe(&mut self, enabled: bool) -> Result<(), crate::Error> {
        lock(&self.engine).set_mpe(enabled);
        Ok(())
    }

    fn validate_automation(
        &mut self,
        automation: &[plughost_core::AutomationEvent],
    ) -> Result<(), crate::Error> {
        let parameters = self.parameter_cache();
        for event in automation {
            if event.slot != 0 {
                return Err(plughost_core::InputError::Slot.into());
            }
            parameters
                .find(event.change.id)
                .ok_or(plughost_core::InputError::UnknownParameter {
                    id: event.change.id,
                })?
                .change_value(&event.change)?;
        }
        Ok(())
    }

    fn validate_events(&mut self, events: &plughost_core::Events) -> Result<(), crate::Error> {
        let engine = lock(&self.engine);
        let prepared = engine.prepared.as_ref().ok_or(Vst3Error::NotPrepared)?;
        if let Some(event) = events.iter().find(|event| {
            !prepared
                .event_inputs
                .get(event.port)
                .copied()
                .unwrap_or(false)
        }) {
            return Err(plughost_core::InputError::EventPort { port: event.port }.into());
        }
        Ok(())
    }

    fn process(
        &mut self,
        context: &plughost_core::BlockContext,
        input: &[&[S]],
        output: &mut [&mut [S]],
        automation: &[plughost_core::AutomationEvent],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), crate::Error> {
        if automation.iter().any(|event| event.slot != 0) {
            return Err(plughost_core::InputError::Slot.into());
        }
        let changes: Vec<_> = automation.iter().map(|event| event.change).collect();
        Ok(lock(&self.engine).process(context, input, output, &changes, events, produced)?)
    }
}

pub(super) fn parameter_info(info: &Vst3ParameterInfo) -> ParameterInfo {
    let flag = |bit: i32| info.flags & bit != 0;
    {
        let mut parameter_info = ParameterInfo::new(u64::from(info.id), wide_string(&info.title));
        parameter_info.short_title = wide_string(&info.shortTitle);
        parameter_info.units = wide_string(&info.units);
        parameter_info.step_count = info.stepCount.max(0) as u32;
        parameter_info.default_value =
            crate::parameter_values::normalized(info.defaultNormalizedValue, 0.0, 1.0);
        parameter_info.flags = {
            let mut parameter_flags = ParameterFlags::default();
            parameter_flags.discrete = info.stepCount > 0;
            parameter_flags.automatable = flag(ParameterFlags_::kCanAutomate);
            parameter_flags.read_only = flag(ParameterFlags_::kIsReadOnly);
            parameter_flags.hidden = flag(ParameterFlags_::kIsHidden);
            parameter_flags.bypass = flag(ParameterFlags_::kIsBypass);
            parameter_flags.list = flag(ParameterFlags_::kIsList);
            parameter_flags.program_change = flag(ParameterFlags_::kIsProgramChange);
            parameter_flags
        };
        parameter_info
    }
}

fn state_kind(purpose: plughost_core::StatePurpose) -> Result<StateKind, Vst3Error> {
    match purpose {
        plughost_core::StatePurpose::Project => Ok(StateKind::Project),
        plughost_core::StatePurpose::Preset => Ok(StateKind::Preset),
        plughost_core::StatePurpose::DefaultPreset => Ok(StateKind::Default),
        plughost_core::StatePurpose::TrackPreset => Ok(StateKind::TrackPreset),
        _ => Err(Vst3Error::StatePurposeUnsupported),
    }
}

/// A controller that keeps no state of its own answers kNotImplemented, as the SDK's default
/// controller does; only a rejection fails the restore.
fn controller_result(result: i32) -> Result<(), Vst3Error> {
    if result == kResultOk || result == kNotImplemented {
        Ok(())
    } else {
        Err(Vst3Error::SetState(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_outside_the_normalized_range_is_clamped_and_one_not_a_number_is_none() {
        for (reported, default) in [
            (0.5, Some(0.5)),
            (1.000_1, Some(1.0)),
            (-1.0, Some(0.0)),
            (f64::NAN, None),
        ] {
            let info = Vst3ParameterInfo {
                id: 0,
                title: [0; 128],
                shortTitle: [0; 128],
                units: [0; 128],
                stepCount: 0,
                defaultNormalizedValue: reported,
                unitId: 0,
                flags: 0,
            };
            assert_eq!(parameter_info(&info).default_value, default, "{reported}");
        }
    }
}
