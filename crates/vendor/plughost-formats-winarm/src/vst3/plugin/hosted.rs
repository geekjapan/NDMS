use plughost_core::internal::{validate_normalized, validate_parameter_text};
use plughost_core::{
    BypassState, Capabilities, Diagnostic, DiagnosticBatch, DiagnosticSeverity, FactoryPresetId,
    InputError, MAX_STATE_BYTES, Support,
};
use vst3::Steinberg::Vst::{
    IComponentHandlerTrait, IEditControllerTrait, IProgramListDataTrait, IUnitInfo, IUnitInfoTrait,
    String128,
};
use vst3::Steinberg::kResultOk;

use super::*;
use crate::errors::Error;
use crate::hosted::{BlockProcessor, EditorRequest, EditorView, HostedPlugin, ResizeRequest};

impl HostedPlugin for Plugin {
    /// Reports output events the plugin produced that have no MIDI 1.0 form, the MIDI system
    /// messages it was sent, which VST3 has no event for, the packets it was sent that reached it
    /// in no form, and the live MIDI controllers its MIDI learn had no room for; none is
    /// delivered.
    fn take_diagnostics(&self) -> plughost_core::DiagnosticBatch {
        let unlearned = self
            .midi_learn
            .as_ref()
            .map_or(0, |learn| learn.queue.take_dropped());
        let learn = (unlearned > 0).then(|| {
            Diagnostic::new(
                DiagnosticSeverity::Warning,
                super::super::errors::midi_learn_dropped(unlearned),
                Some(self.info.id.clone()),
                None,
                None,
                false,
            )
        });
        DiagnosticBatch::new(
            self.handler
                .undelivered
                .take(Some(&self.info.id))
                .chain(learn)
                .collect(),
            0,
        )
    }

    /// Full native bus order. Current activation is only known after host preparation.
    fn audio_buses(&mut self) -> Result<Vec<plughost_core::AudioBusInfo>, Error> {
        let instance = {
            let engine = lock(&self.engine);
            if let Some(prepared) = &engine.prepared {
                return Ok(prepared.audio_buses.clone());
            }
            engine.handle()?
        };
        Ok(instance.audio_buses()?)
    }

    /// Event buses in both directions, inputs first; each ID is the bus index. The note
    /// expressions are the controller's, asked now without the engine lock.
    fn event_ports(&mut self) -> Result<Vec<plughost_core::EventPortInfo>, Error> {
        let (mut ports, instance) = {
            let engine = lock(&self.engine);
            match &engine.prepared {
                Some(prepared) => (Some(prepared.queried.event_ports.clone()), engine.handle()?),
                None => (None, engine.handle()?),
            }
        };
        let Some(ports) = ports.as_mut() else {
            return Ok(instance.event_ports()?);
        };
        // The cache leaves the input buses' note expressions unknown; a controller-only port's
        // are unsupported.
        for port in ports.iter_mut() {
            if port.direction == plughost_core::AudioDirection::Input
                && port.note_expression == Support::Unknown
            {
                port.note_expression = instance.note_expressions(port.id);
            }
        }
        Ok(std::mem::take(ports))
    }

    /// VST3 negotiates speaker arrangements but has no complete configuration enumerator.
    fn audio_configurations(&mut self) -> Result<Vec<plughost_core::AudioConfiguration>, Error> {
        lock(&self.engine).instance()?;
        Ok(Vec::new())
    }

    /// Negotiates every requested bus, deactivating omitted buses. Preparation failure
    /// may invalidate this instance; the helper stages another instance before replacement.
    /// Reserves native audio storage for the maximum block size. Larger maxima increase
    /// memory requirements; native plugin code and control callbacks may still allocate while processing.
    fn prepare_audio(
        &mut self,
        config: &plughost_core::AudioConfig,
    ) -> Result<Vec<plughost_core::AudioBusInfo>, Error> {
        let parameters = self.parameter_cache();
        let buses = lock(&self.engine).prepare_audio(config, &parameters)?;
        self.seed_held_values();
        Ok(buses)
    }

    fn bypass(&mut self) -> Result<plughost_core::BypassState, Error> {
        let Some(id) = self.bypass_parameter() else {
            return Ok(BypassState::new(Support::Unsupported, None));
        };
        self.sync_controller();
        // A value that is not finite leaves the state unknown.
        Ok(BypassState::new(
            Support::Supported,
            self.controller_value(id).map(|value| value >= 0.5),
        ))
    }

    /// Uses the plugin's native bypass parameter; no host dry path is substituted.
    fn set_bypass(&mut self, enabled: bool) -> Result<(), Error> {
        let id = self
            .bypass_parameter()
            .ok_or(Vst3Error::BypassUnsupported)?;
        let value = if enabled { 1.0 } else { 0.0 };
        if !self.handler.can_edit(id) {
            return Err(Vst3Error::Input(plughost_core::InputError::EventCapacity).into());
        }
        // As `set_parameter`, the controller's answer is not checked: some plugins refuse every
        // `setParamNormalized` and take the change only through `performEdit`.
        // SAFETY: a ComPtr keeps the controller alive, the handler is this host's own, and both
        // calls take plain values.
        unsafe {
            self.controller.setParamNormalized(id, value);
            if self.handler.performEdit(id, value) != kResultOk {
                return Err(Vst3Error::Input(plughost_core::InputError::EventCapacity).into());
            }
        }
        Ok(self.flush_edits()?)
    }

    /// Takes the controller's notifications, after delivering the values the processing thread
    /// handed back and reading a changed parameter list again.
    fn take_parameter_events(&mut self) -> plughost_core::ParameterEventBatch {
        self.sync_controller();
        self.parameter_cache();
        let batch = self.handler.events.take();
        // The plugin changed its values itself; the processing side takes them again.
        if batch.resync_required || batch.events.contains(&ParameterEvent::ValuesChanged) {
            self.seed_held_values();
        }
        batch
    }

    fn factory_presets(&mut self) -> Result<Vec<plughost_core::FactoryPreset>, Error> {
        Ok(Plugin::factory_presets(self)?)
    }

    /// Selects through the unit's program-change parameter and flushes it to the processor.
    /// Prepare first. Pending edits are discarded. The caller must stage on a separate instance
    /// for failure atomicity.
    fn select_factory_preset(&mut self, id: &plughost_core::FactoryPresetId) -> Result<(), Error> {
        let FactoryPresetId::Vst3 {
            unit_id,
            program_index,
            ..
        } = id
        else {
            return Err(Vst3Error::InvalidFactoryPreset.into());
        };
        if !self
            .factory_presets()?
            .iter()
            .any(|preset| preset.id == *id)
        {
            return Err(Vst3Error::InvalidFactoryPreset.into());
        }
        if lock(&self.engine).prepared.is_none() {
            return Err(Vst3Error::NotPrepared.into());
        }
        let parameters = self.parameter_cache();
        let index = (0..parameters.len())
            .find(|&index| {
                let flags = parameters.info(index).flags;
                parameters.unit(index) == *unit_id && flags.program_change && !flags.read_only
            })
            .ok_or(Vst3Error::FactoryPresetsUnsupported)?;
        let steps = parameters.info(index).step_count;
        let value = if steps == 0 {
            0.0
        } else {
            f64::from(*program_index) / f64::from(steps)
        };
        if value > 1.0 {
            return Err(Vst3Error::FactoryPresetMetadata.into());
        }
        let id = parameters.native_id(index);
        self.handler.take_pending();
        // As `set_parameter`, the controller's answer is not checked: some plugins refuse every
        // `setParamNormalized` and take the change only through `performEdit`.
        // SAFETY: a ComPtr keeps the controller alive, the handler is this host's own, and both
        // calls take plain values.
        unsafe {
            self.controller.setParamNormalized(id, value);
            if self.handler.performEdit(id, value) != kResultOk {
                return Err(Vst3Error::Input(plughost_core::InputError::EventCapacity).into());
            }
        }
        Ok(self.flush_edits()?)
    }

    /// Saves the data the component's `IProgramListData` gives of a listed program.
    fn program_data(&mut self, id: &plughost_core::FactoryPresetId) -> Result<Vec<u8>, Error> {
        let (programs, list_id, program_index) = self.program_list_data(id)?;
        let stream = MemoryStream::bounded(StateKind::Preset, MAX_STATE_BYTES);
        // SAFETY: a ComPtr keeps the interface alive, and the stream is this host's own, alive
        // across the call.
        let result =
            unsafe { programs.getProgramData(list_id, program_index, stream_ptr(&stream)) };
        if stream.exceeded() {
            return Err(Vst3Error::StateTooLarge.into());
        }
        if result != kResultOk {
            return Err(Vst3Error::GetProgramData(result).into());
        }
        Ok(stream.take_bytes())
    }

    /// Replaces a listed program's data through the component's `IProgramListData`.
    fn set_program_data(
        &mut self,
        id: &plughost_core::FactoryPresetId,
        data: &[u8],
    ) -> Result<(), Error> {
        if data.len() > MAX_STATE_BYTES {
            return Err(Vst3Error::Input(InputError::StateSize).into());
        }
        let (programs, list_id, program_index) = self.program_list_data(id)?;
        let stream = MemoryStream::from_bytes(data, StateKind::Preset);
        // SAFETY: a ComPtr keeps the interface alive, and the stream is this host's own, alive
        // across the call.
        let result =
            unsafe { programs.setProgramData(list_id, program_index, stream_ptr(&stream)) };
        if result != kResultOk {
            return Err(Vst3Error::SetProgramData(result).into());
        }
        Ok(())
    }

    /// Queries native interfaces without creating an editor or serializing state.
    fn capabilities(&mut self) -> Result<Capabilities, Error> {
        let automation = self
            .parameter_cache()
            .infos()
            .iter()
            .any(|info| info.flags.automatable)
            .into();
        let queried = self.queried()?;
        let factory_presets =
            self.controller
                .cast::<IUnitInfo>()
                .map_or(Support::Unsupported, |units| {
                    // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
                    count_support(unsafe { units.getProgramListCount() })
                });
        Ok({
            let mut capabilities = Capabilities::default();
            capabilities.embedded_editor = if self.editor.is_some() {
                Support::Supported
            } else {
                Support::Unknown
            };
            capabilities.bus_discovery = Support::Supported;
            capabilities.note_input = queried.note_input;
            capabilities.note_output = queried.note_output;
            capabilities.sample_accurate_automation = automation;
            // IComponent has state methods but no query establishing that the plugin implements them.
            capabilities.state = Support::Unknown;
            capabilities.factory_presets = factory_presets;
            capabilities.f32 = queried.f32;
            capabilities.f64 = queried.f64;
            capabilities
        })
    }

    fn info(&self) -> &PluginInfo {
        &self.info
    }

    /// Negotiates the main bus layouts, sets up processing, and activates the plugin.
    /// Reserves native audio storage for the maximum block size. Larger maxima increase
    /// memory requirements; native plugin code and control callbacks may still allocate while processing.
    fn prepare(&mut self, config: &ProcessConfig) -> Result<(), Error> {
        let parameters = self.parameter_cache();
        lock(&self.engine).prepare(config, &parameters)?;
        self.seed_held_values();
        Ok(())
    }

    fn processor(&self) -> Box<dyn BlockProcessor> {
        Box::new(Plugin::processor(self))
    }

    /// Delivers edits to a prepared processor on `thread`, the thread that processes it.
    fn set_audio_thread(&mut self, thread: Arc<dyn AudioThread>) {
        self.audio = AudioCalls::new(thread);
    }

    fn timing(&self) -> Result<PluginTiming, Error> {
        Ok(Plugin::timing(self)?)
    }

    fn parameters(&mut self) -> Vec<(ParameterInfo, Option<f64>)> {
        Plugin::parameters(self)
            .into_iter()
            .map(|info| {
                let value = Plugin::parameter_value(self, info.id);
                (info, value)
            })
            .collect()
    }

    fn parameter_value(&mut self, id: u64) -> Result<Option<f64>, Error> {
        Ok(Plugin::known_parameter_value(self, id)?)
    }

    fn parameter_for_function(
        &mut self,
        function: plughost_core::ParameterFunction,
    ) -> Result<Option<u64>, Error> {
        Ok(Plugin::parameter_for_function(self, function))
    }

    fn compatible_parameter(
        &mut self,
        old_class: &plughost_core::PluginId,
        old: u64,
    ) -> Result<Option<u64>, Error> {
        Ok(Plugin::compatible_parameter(self, old_class, old))
    }

    /// Tells the controller the track it plays on with `IInfoListener`, when it implements it:
    /// the channel's name and color, or neither for no track.
    fn set_track_info(&mut self, track: Option<&plughost_core::TrackInfo>) {
        use vst3::Steinberg::Vst::ChannelContext::{
            IInfoListener, IInfoListenerTrait, kChannelColorKey, kChannelNameKey,
            kChannelNameLengthKey,
        };
        use vst3::Steinberg::Vst::{IAttributeList, IAttributeListTrait};
        let Some(listener) = self.controller.cast::<IInfoListener>() else {
            return;
        };
        let list = ComWrapper::new(AttributeList::default());
        if let Some(name) = track.and_then(|track| track.name.as_deref()) {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: the keys are the SDK's NUL-terminated constants, and `wide` is a
            // NUL-terminated string the list copies.
            unsafe {
                list.setString(kChannelNameKey, wide.as_ptr());
                list.setInt(kChannelNameLengthKey, (wide.len() - 1) as i64);
            }
        }
        if let Some(color) = track.and_then(|track| track.color) {
            // VST3's ColorSpec packs alpha, red, green and blue from the high byte down.
            let argb = u32::from_be_bytes([color.alpha, color.red, color.green, color.blue]);
            // SAFETY: the key is the SDK's NUL-terminated constant.
            unsafe { list.setInt(kChannelColorKey, i64::from(argb)) };
        }
        let Some(list) = list.to_com_ptr::<IAttributeList>() else {
            return;
        };
        // SAFETY: a ComPtr keeps the listener alive, and the list outlives the call; a plugin
        // that keeps it adds its own reference.
        unsafe { listener.setChannelContextInfos(list.as_ptr()) };
    }

    fn parameter_details(&mut self, id: u64) -> Result<plughost_core::ParameterDetails, Error> {
        use vst3::Steinberg::Vst::{IUnitInfo, IUnitInfoTrait, UnitInfo, kRootUnitId};
        let parameters = self.parameter_cache();
        let index = parameters
            .index(id)
            .ok_or(Vst3Error::Input(InputError::UnknownParameter { id }))?;
        let info = parameters.info(index).clone();
        let plain_at_zero = self.parameter_to_plain(id, 0.0)?;
        let plain_at_one = self.parameter_to_plain(id, 1.0)?;
        if let Some(default) = info.default_value {
            validate_normalized(default).map_err(|_| Vst3Error::ParameterResult)?;
        }
        let groups = if let Some(units) = self.controller.cast::<IUnitInfo>() {
            // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
            let count = unsafe { units.getUnitCount() };
            let mut current = parameters.unit(index);
            let mut seen = std::collections::HashSet::new();
            let mut path = Vec::new();
            while current != -1 {
                if !seen.insert(current) {
                    return Err(Vst3Error::ParameterGroups.into());
                }
                let unit = (0..count).find_map(|index| {
                    // SAFETY: UnitInfo is plain C data the plugin fills in.
                    let mut unit: UnitInfo = unsafe { std::mem::zeroed() };
                    // SAFETY: a ComPtr keeps the interface alive, and the out-parameters are
                    // locals.
                    (unsafe { units.getUnitInfo(index, &mut unit) } == kResultOk
                        && unit.id == current)
                        .then_some(unit)
                });
                // Plugins may leave the root unit implicit, as the SDK's own examples do.
                let Some(unit) = unit else {
                    if current == kRootUnitId {
                        break;
                    }
                    return Err(Vst3Error::ParameterGroups.into());
                };
                path.push(plughost_core::ParameterGroup::new(
                    unit.id.to_string(),
                    wide_string(&unit.name),
                    (unit.programListId != -1).then_some(unit.programListId),
                ));
                current = unit.parentUnitId;
            }
            path.reverse();
            Some(path)
        } else {
            None
        };
        Ok({
            let mut parameter_details =
                plughost_core::ParameterDetails::new(info, plain_at_zero, plain_at_one);
            let native = parameters.native_id(index);
            self.sync_controller();
            // SAFETY: a ComPtr keeps the interface alive, and the calls take plain values.
            let plain = unsafe {
                self.controller
                    .normalizedParamToPlain(native, self.controller.getParamNormalized(native))
            };
            parameter_details.value = plain.is_finite().then_some(plain);
            parameter_details.groups = groups;
            parameter_details
        })
    }

    /// Changes a parameter the way an edit in the plugin's editor does: the controller takes the
    /// value, and the processor receives it with the next process call or flush.
    /// Unknown/read-only IDs and non-finite or unnormalized values are rejected before editing.
    fn set_parameter(&mut self, id: u64, value: f64) -> Result<(), Error> {
        let parameters = self.parameter_cache();
        let index = parameters.index(id).ok_or(Vst3Error::Input(
            plughost_core::InputError::UnknownParameter { id },
        ))?;
        parameters
            .info(index)
            .validate_edit(value)
            .map_err(Vst3Error::Input)?;
        let id = parameters.native_id(index);
        if !self.handler.can_edit(id) {
            return Err(Vst3Error::Input(plughost_core::InputError::EventCapacity).into());
        }
        // SAFETY: a ComPtr keeps the controller alive, the handler is this host's own, and both
        // calls take plain values.
        unsafe {
            self.controller.setParamNormalized(id, value);
            if self.handler.performEdit(id, value) != kResultOk {
                return Err(Vst3Error::Input(plughost_core::InputError::EventCapacity).into());
            }
        }
        Ok(())
    }

    /// Uses the controller's display formatter, including its units and nonlinear scale.
    fn parameter_text(&mut self, id: u64, value: f64) -> Result<String, Error> {
        let id = self.parameter_id(id)?;
        validate_normalized(value).map_err(Vst3Error::Input)?;
        let mut text: String128 = [0; 128];
        // SAFETY: a ComPtr keeps the interface alive, and `text` is a local String128.
        let result = unsafe { self.controller.getParamStringByValue(id, value, &mut text) };
        if result != kResultOk {
            return Err(Vst3Error::ParameterConversion.into());
        }
        Ok(wide_string(&text))
    }

    /// Parses without editing. A native rejection is an invalid text error, never a default value.
    fn parameter_from_text(&mut self, id: u64, text: &str) -> Result<f64, Error> {
        let id = self.parameter_id(id)?;
        validate_parameter_text(text).map_err(Vst3Error::Input)?;
        let mut wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let mut value = 0.0;
        // SAFETY: a ComPtr keeps the interface alive, `wide` is a NUL-terminated local, and `value`
        // a local.
        let result = unsafe {
            self.controller
                .getParamValueByString(id, wide.as_mut_ptr(), &mut value)
        };
        if result != kResultOk {
            return Err(Vst3Error::Input(InputError::ParameterText).into());
        }
        validate_normalized(value).map_err(|_| Vst3Error::ParameterResult)?;
        Ok(value)
    }

    /// Uses VST3's native conversion rather than interpolating the endpoints.
    fn parameter_to_plain(&mut self, id: u64, value: f64) -> Result<f64, Error> {
        let id = self.parameter_id(id)?;
        validate_normalized(value).map_err(Vst3Error::Input)?;
        // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
        let plain = unsafe { self.controller.normalizedParamToPlain(id, value) };
        if !plain.is_finite() {
            return Err(Vst3Error::ParameterResult.into());
        }
        Ok(plain)
    }

    /// The controller owns the plain domain and conversion; no host clamp or linear fallback.
    fn parameter_to_normalized(&mut self, id: u64, plain: f64) -> Result<f64, Error> {
        let id = self.parameter_id(id)?;
        if !plain.is_finite() {
            return Err(Vst3Error::Input(InputError::PlainParameterValue).into());
        }
        // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
        let value = unsafe { self.controller.plainParamToNormalized(id, plain) };
        validate_normalized(value).map_err(|_| Vst3Error::ParameterResult)?;
        Ok(value)
    }

    /// Saves the component and controller state, after delivering pending edits to the processor
    /// with a process call that carries audio, as some plugins read edits from no other.
    fn save_state(&mut self, purpose: plughost_core::StatePurpose) -> Result<PluginState, Error> {
        let kind = state_kind(purpose)?;
        let component = MemoryStream::from_bytes(&[], kind);
        self.deliver_edits_with_audio()?;
        let instance = lock(&self.engine).handle()?;
        // SAFETY: a ComPtr keeps the interface alive, and the stream is this host's own, alive
        // across the call.
        let result = unsafe { instance.component.getState(stream_ptr(&component)) };
        if component.exceeded() {
            return Err(Vst3Error::StateTooLarge.into());
        }
        if result != kResultOk {
            return Err(Vst3Error::GetState(result).into());
        }
        self.sync_controller();
        let component = component.take_bytes();
        let controller =
            MemoryStream::bounded(kind, plughost_core::MAX_STATE_BYTES - component.len());
        // SAFETY: a ComPtr keeps the interface alive, and the stream is this host's own, alive
        // across the call.
        let result = unsafe { self.controller.getState(stream_ptr(&controller)) };
        if controller.exceeded() {
            return Err(Vst3Error::StateTooLarge.into());
        }
        // As on restore, a controller without state of its own may not implement it; it then
        // has none, which differs from an empty state.
        let controller = if result == kResultOk {
            Some(controller.take_bytes())
        } else if result == kNotImplemented {
            None
        } else {
            return Err(Vst3Error::GetState(result).into());
        };
        Ok(PluginState::new(&self.info, component, controller))
    }

    /// Restores a state saved from this plugin class. Edits not yet delivered are discarded.
    fn restore_state(
        &mut self,
        state: &PluginState,
        purpose: plughost_core::StatePurpose,
    ) -> Result<(), Error> {
        Ok(self.restore(state, state_kind(purpose)?)?)
    }

    /// Clears the plugin's internal audio state (reverb tails, delay lines, envelopes) by
    /// deactivating and reactivating it, keeping its configuration, parameters, and editor.
    fn reset(&mut self) -> Result<(), Error> {
        lock(&self.engine).reset()?;
        // A plugin may change its note expressions as it activates again; the next block takes
        // them without waiting for `idle`.
        self.refresh_note_expressions();
        Ok(())
    }

    unsafe fn open_editor(
        &mut self,
        parent: *mut c_void,
        resize: ResizeRequest,
    ) -> Result<EditorView, Error> {
        // SAFETY: the caller guarantees `parent` is a live native view, as this method requires.
        let (width, height) = unsafe { Plugin::open_editor(self, parent, resize)? };
        Ok(EditorView::Embedded { width, height })
    }

    fn close_editor(&mut self) {
        Plugin::close_editor(self);
    }

    fn take_editor_request(&mut self) -> Option<EditorRequest> {
        self.handler
            .take_editor_requested()
            .then_some(crate::EditorRequest::Open)
    }

    fn editor_can_resize(&mut self) -> bool {
        self.editor.as_ref().is_some_and(Editor::can_resize)
    }

    /// Offers the size the user dragged the editor window to; returns the size the view accepted.
    fn resize_editor(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.editor
            .as_ref()
            .map(|editor| editor.resize(width, height))
    }

    /// The size the open view reports now.
    fn editor_size(&mut self) -> Option<(u32, u32)> {
        self.editor.as_ref().map(Editor::size)
    }

    /// Keeps the desktop scale for the views opened from now on.
    #[cfg(target_os = "linux")]
    fn set_editor_scale(&mut self, scale: f64) -> Option<(u32, u32)> {
        self.editor_scale = Some(scale);
        None
    }

    /// Applies the monitor scale when the Windows view supports it and returns its pixel size.
    #[cfg(target_os = "windows")]
    fn set_editor_scale(&mut self, scale: f64) -> Option<(u32, u32)> {
        self.editor.as_ref()?.set_scale(scale)
    }

    /// Serves what the controller needs from the owning thread: values the processing thread
    /// handed back, the controllers queued for its MIDI learn, and new MIDI controller
    /// assignments and note expressions after it reports them; on Linux, also the timers and
    /// descriptor handlers it registered with the host's run loop. Call it regularly from that
    /// thread.
    fn idle(&mut self) {
        #[cfg(target_os = "linux")]
        {
            let now = std::time::Instant::now();
            self._host.run_loop.serve(now);
            self._module.run_loop().serve(now);
            if let Some(editor) = &self.editor {
                editor.run_loop().serve(now);
            }
        }
        self.sync_controller();
        if let Some(learn) = &self.midi_learn {
            learn.deliver();
        }
        if self.handler.take_midi_mapping_changed() {
            let parameters = self.parameter_cache();
            let inputs = lock(&self.engine)
                .prepared
                .as_ref()
                .map(|prepared| prepared.event_inputs.clone());
            if let Some(inputs) = inputs {
                let assignments = midi_assignments(&self.controller, &parameters, &inputs);
                let midi2 = midi2_assignments(&self.controller, &inputs);
                if let Some(prepared) = &mut lock(&self.engine).prepared {
                    prepared.midi_assignments = assignments;
                    prepared.midi2_assignments = midi2;
                }
            }
        }
        self.refresh_note_expressions();
    }
}

fn count_support(count: i32) -> Support {
    if count < 0 {
        Support::Unknown
    } else {
        (count > 0).into()
    }
}
