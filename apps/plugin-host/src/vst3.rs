// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::Path, rc::Rc};

use ndms_plugins::{
    AudioBlock, BLOCK_FRAMES, EditorMoves, MidiEvent, ParameterEvent, ParameterInfo,
    ParameterTiming, PluginDescriptor, PluginError, PluginId, PluginInfo, PluginState,
    PluginTransport, ProcessingStatus, SidechainInput,
    wire::{MAX_EDITOR_MOVES, MAX_EVENTS, MAX_MIDI_EVENTS},
};
#[cfg(target_os = "macos")]
use objc2::{MainThreadMarker, rc::Retained};
#[cfg(target_os = "macos")]
use objc2_app_kit::NSView;
#[cfg(target_os = "macos")]
use objc2_foundation::NSSize;
use plughost_core::{
    AudioBusConfig, AudioBusRole, AudioConfig, AudioDirection, AutomationEvent, BarPosition,
    BlockContext, Event, EventData, Events, HostIdentity, Layout, LoopRegion, Note,
    ParameterChange, ParameterEvent as NativeParameterEvent, PluginKind, PluginTiming,
    ProcessConfig, ProcessMode, SampleFormat, StatePurpose, TimeSignature, Transport,
    render::{Process, Tail},
};
use plughost_formats::{
    HostedPlugin,
    vst3::{Module, Plugin},
};
#[cfg(all(windows, target_arch = "aarch64"))]
use plughost_formats_winarm as plughost_formats;

use plughost_formats::EditorView;

use crate::backend::PluginBackend;

mod restore;

fn host_identity() -> HostIdentity {
    HostIdentity::new("NDMS", "NDMS", env!("CARGO_PKG_VERSION"))
}

fn native_error(error: plughost_formats::Error) -> PluginError {
    PluginError::Worker(format!("VST3 {error}"))
}

fn load_module(path: &Path) -> Result<Rc<Module>, PluginError> {
    // The caller opted into this exact bundle. This call runs only in the worker process.
    unsafe { Module::load_with_host(path, &host_identity()) }.map_err(native_error)
}

fn descriptor(info: &plughost_core::PluginInfo) -> Result<PluginDescriptor, PluginError> {
    let vendor = info.vendor.trim();
    Ok(PluginDescriptor {
        sidechain: None,
        instrument: info.kind == PluginKind::Instrument,
        id: format!("vst3:{}", info.id.class_id()).parse()?,
        name: info.name.clone(),
        vendor: (!vendor.is_empty()).then(|| vendor.to_owned()),
        category: (!info.categories.is_empty()).then(|| info.categories.join("|")),
        version: info.version.parse().unwrap_or_default(),
    })
}

fn prepare_sidechain(plugin: &mut Plugin, rate: f64, mode: ProcessMode) -> Option<SidechainInput> {
    let buses = plugin.audio_buses().ok()?;
    let has_bus = |direction, index, role| {
        buses
            .iter()
            .any(|bus| bus.direction == direction && bus.index == index && bus.role == role)
    };
    if !has_bus(AudioDirection::Input, 0, AudioBusRole::Main)
        || !has_bus(AudioDirection::Input, 1, AudioBusRole::Auxiliary)
        || !has_bus(AudioDirection::Output, 0, AudioBusRole::Main)
    {
        return None;
    }
    let main = AudioBusConfig::new(0, Layout::Stereo, true);
    for (layout, key, channels) in [
        (Layout::Stereo, SidechainInput::Stereo, 2),
        (Layout::Mono, SidechainInput::Mono, 1),
    ] {
        let config = AudioConfig::new(
            rate,
            BLOCK_FRAMES,
            SampleFormat::F32,
            vec![main, AudioBusConfig::new(1, layout, true)],
            vec![main],
        )
        .with_mode(mode);
        let Ok(active) = plugin.prepare_audio(&config) else {
            continue;
        };
        let accepted = |direction, index, count| {
            active.iter().any(|bus| {
                bus.direction == direction
                    && bus.index == index
                    && bus.active == Some(true)
                    && bus.channels == count
            })
        };
        if accepted(AudioDirection::Input, 0, 2)
            && accepted(AudioDirection::Input, 1, channels)
            && accepted(AudioDirection::Output, 0, 2)
        {
            return Some(key);
        }
    }
    None
}

fn prepare(
    plugin: &mut Plugin,
    config: &ProcessConfig,
) -> Result<Option<SidechainInput>, PluginError> {
    if config.input == Layout::Stereo
        && let Some(key) = prepare_sidechain(plugin, config.sample_rate, config.mode)
    {
        return Ok(Some(key));
    }
    plugin.prepare(config).map_err(native_error)?;
    Ok(None)
}

pub fn scan(path: &Path) -> Result<Vec<PluginDescriptor>, PluginError> {
    let module = load_module(path)?;
    let classes = module.classes();
    let mut catalog = classes
        .iter()
        .map(descriptor)
        .collect::<Result<Vec<_>, _>>()?;
    let mut ids = std::collections::HashSet::new();
    if catalog.iter().any(|item| !ids.insert(item.id)) {
        return Err(PluginError::Worker(
            "ambiguous VST3 class ID in the selected module".into(),
        ));
    }
    for (class, descriptor) in classes.iter().zip(&mut catalog) {
        if class.kind == PluginKind::Effect
            && let Ok(mut plugin) =
                Plugin::new(&module, class.id.class_id().as_str(), &host_identity())
        {
            descriptor.sidechain = prepare_sidechain(&mut plugin, 48_000.0, ProcessMode::Realtime);
            plugin.unprepare();
        }
    }
    Ok(catalog)
}

pub struct Vst3Unit {
    plugin: Plugin,
    config: ProcessConfig,
    context: BlockContext,
    info: PluginInfo,
    input_events: Events,
    output_events: Events,
    sleep_candidate: bool,
    sleep_status: ProcessingStatus,
    quiet_frames: u64,
    sleep_after: Option<u64>,
    touched: Option<u32>,
    signals: EditorMoves,
}

fn required_quiet_frames(sample_rate: f64, timing: PluginTiming) -> Option<u64> {
    let Tail::Samples(tail) = timing.tail else {
        return None;
    };
    if timing.restart_required || timing.latency_changed {
        return None;
    }
    Some(u64::from(tail.max((sample_rate / 4.0) as u32)) + u64::from(timing.latency))
}

impl Vst3Unit {
    /// Drains plug-in parameter notices into both the last-touched record and the editor signals.
    fn note_touch(&mut self) {
        let batch = HostedPlugin::take_parameter_events(&mut self.plugin);
        self.signals.state_changed |= batch.resync_required;
        for notice in batch.events {
            match notice {
                NativeParameterEvent::BeginEdit { id } => {
                    if let Ok(id) = u32::try_from(id) {
                        self.touched = Some(id);
                        if self.info.parameters.iter().any(|info| info.id == id)
                            && self.signals.gestures.len() < MAX_EDITOR_MOVES
                        {
                            self.signals.gestures.push((id, true));
                        }
                    }
                }
                NativeParameterEvent::EndEdit { id } => {
                    if let Ok(id) = u32::try_from(id)
                        && self.info.parameters.iter().any(|info| info.id == id)
                        && self.signals.gestures.len() < MAX_EDITOR_MOVES
                    {
                        self.signals.gestures.push((id, false));
                    }
                }
                NativeParameterEvent::Value { id, .. } => {
                    self.touched = u32::try_from(id).ok();
                }
                NativeParameterEvent::ValuesChanged
                | NativeParameterEvent::Dirty { dirty: true } => {
                    self.signals.state_changed = true;
                }
                _ => {}
            }
        }
    }

    pub fn open(path: &Path, id: PluginId, sample_rate: f64) -> Result<Self, PluginError> {
        if !(8_000.0..=192_000.0).contains(&sample_rate) {
            return Err(PluginError::InvalidRequest("sample rate outside 8–192 kHz"));
        }
        let PluginId::Vst3(_) = id else {
            return Err(PluginError::InvalidRequest("expected a VST3 class ID"));
        };
        let module = load_module(path)?;
        let mut classes = module
            .classes()
            .into_iter()
            .filter(|info| descriptor(info).is_ok_and(|descriptor| descriptor.id == id));
        let info = classes
            .next()
            .ok_or_else(|| PluginError::Worker(format!("VST3 class {id} is missing")))?;
        if classes.next().is_some() {
            return Err(PluginError::Worker(format!("ambiguous VST3 class {id}")));
        }
        let mut plugin = Plugin::new(&module, info.id.class_id().as_str(), &host_identity())
            .map_err(native_error)?;
        let instrument = info.kind == PluginKind::Instrument;
        if instrument
            && !plugin
                .event_ports()
                .map_err(native_error)?
                .iter()
                .any(|port| port.direction == AudioDirection::Input && port.index == 0)
        {
            return Err(PluginError::Rejected(
                "VST3 instrument has no primary event input".into(),
            ));
        }
        let config = ProcessConfig::new(
            sample_rate,
            BLOCK_FRAMES,
            SampleFormat::F32,
            if instrument {
                Layout::None
            } else {
                Layout::Stereo
            },
            Layout::Stereo,
        )
        .with_mode(ProcessMode::Realtime);
        let mut descriptor = descriptor(&info)?;
        descriptor.sidechain = prepare(&mut plugin, &config)?;
        let latency_frames = Process::<f32>::latency(&plugin).map_err(native_error)?;
        let sleep_candidate = info.kind == PluginKind::Effect;
        let parameters = plugin
            .parameters()
            .into_iter()
            .filter_map(|(parameter, value)| {
                if parameter.flags.read_only {
                    return None;
                }
                let default = parameter.default_value.or(value)?;
                if !(0.0..=1.0).contains(&default) {
                    return None;
                }
                Some(ParameterInfo {
                    id: u32::try_from(parameter.id).ok()?,
                    name: parameter.title,
                    min: 0.0,
                    max: 1.0,
                    default: default as f32,
                })
            })
            .collect();
        Ok(Self {
            plugin,
            config,
            context: BlockContext::new(BLOCK_FRAMES),
            info: PluginInfo {
                descriptor,
                sample_rate,
                latency_frames,
                supports_offline_info: true,
                parameter_timing: ParameterTiming::SampleOffset,
                instrument,
                parameters,
            },
            input_events: Events::for_block(),
            output_events: Events::for_block(),
            sleep_candidate,
            sleep_status: ProcessingStatus {
                automatic: false,
                held_by_editor: false,
                idle: false,
                native_blocks: 0,
            },
            quiet_frames: 0,
            sleep_after: None,
            touched: None,
            signals: EditorMoves::default(),
        })
    }

    fn wake_processing(&mut self) {
        self.quiet_frames = 0;
        self.sleep_status.idle = false;
    }

    fn sleep_threshold(&mut self) -> Option<u64> {
        // Skipping VST3 calls stops its continuous sample counter.
        if !matches!(
            self.plugin.process_context_requirements(),
            Ok(None | Some(0))
        ) || !self
            .plugin
            .event_ports()
            .is_ok_and(|ports| ports.is_empty())
        {
            return None;
        }
        let timing = HostedPlugin::timing(&self.plugin).ok()?;
        required_quiet_frames(self.info.sample_rate, timing)
    }

    fn skip_quiet_block(&mut self) -> bool {
        if self.sleep_status.idle {
            return true;
        }
        if self.quiet_frames == 0
            || self
                .sleep_after
                .is_some_and(|frames| self.quiet_frames >= frames)
        {
            self.sleep_after = self.sleep_threshold();
        }
        self.sleep_after
            .is_some_and(|frames| self.quiet_frames >= frames)
    }

    fn validate_value(&self, id: u32, value: f32) -> Result<(), PluginError> {
        if !(0.0..=1.0).contains(&value) || !self.info.parameters.iter().any(|info| info.id == id) {
            return Err(PluginError::Rejected(
                "unknown VST3 parameter or value outside 0..=1".into(),
            ));
        }
        Ok(())
    }
}

impl PluginBackend for Vst3Unit {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn set_transport(&mut self, position: Option<PluginTransport>) {
        let context = BlockContext::new(BLOCK_FRAMES);
        self.context = position.map_or(context, |position| {
            let mut transport = Transport::new(position.sample_position, position.playing);
            transport.beat_position = Some(position.beat_position);
            transport.tempo = Some(position.tempo);
            let bar_length = 4.0 * f64::from(position.numerator) / f64::from(position.denominator);
            let bar_number = (position.beat_position / bar_length).floor() as i32;
            transport.bar_position = Some(BarPosition::new(position.bar_start(), bar_number));
            if let (Ok(numerator), Ok(denominator)) = (
                u16::try_from(position.numerator),
                u16::try_from(position.denominator),
            ) && denominator.is_power_of_two()
            {
                transport.time_signature = Some(TimeSignature::new(numerator, denominator));
            }
            transport.loop_region = position.loop_region.map(|region| {
                let [start, end] = region.beats;
                let [sample_start, sample_end] = region.samples;
                LoopRegion::new(start, end, sample_start, sample_end)
            });
            context.with_transport(transport)
        });
    }

    fn process(
        &mut self,
        input: &AudioBlock,
        sidechain: Option<&AudioBlock>,
        events: &[ParameterEvent],
        midi: &[MidiEvent],
    ) -> Result<AudioBlock, PluginError> {
        if (!self.info.instrument && !midi.is_empty())
            || midi.len() > MAX_MIDI_EVENTS
            || midi.iter().any(|event| !event.is_valid())
            || midi
                .windows(2)
                .any(|pair| pair[0].frame_offset > pair[1].frame_offset)
        {
            return Err(PluginError::InvalidRequest("invalid VST3 MIDI block"));
        }
        if input.iter().flatten().any(|value| !value.is_finite())
            || events.len() > MAX_EVENTS
            || events
                .iter()
                .any(|event| event.frame_offset as usize >= BLOCK_FRAMES)
            || events
                .windows(2)
                .any(|pair| pair[0].frame_offset > pair[1].frame_offset)
        {
            return Err(PluginError::Rejected(
                "invalid VST3 audio or automation block".into(),
            ));
        }
        let quiet = self.sleep_candidate
            && self.sleep_status.automatic
            && !self.sleep_status.held_by_editor
            && events.is_empty()
            && midi.is_empty()
            && input
                .iter()
                .chain(sidechain.into_iter().flatten())
                .flatten()
                .all(|sample| *sample == 0.0);
        if quiet && self.skip_quiet_block() {
            self.sleep_status.idle = true;
            return Ok([[0.0; 2]; BLOCK_FRAMES]);
        }

        let automation = events
            .iter()
            .map(|event| {
                self.validate_value(event.id, event.value)?;
                Ok(AutomationEvent::new(
                    0,
                    ParameterChange::new(
                        u64::from(event.id),
                        event.frame_offset as usize,
                        f64::from(event.value),
                    ),
                ))
            })
            .collect::<Result<Vec<_>, PluginError>>()?;
        Process::<f32>::validate_automation(&mut self.plugin, &automation)
            .map_err(|error| PluginError::Rejected(format!("VST3 automation {error}")))?;
        let channels = match self.info.descriptor.sidechain {
            Some(SidechainInput::Mono) => 3,
            Some(SidechainInput::Stereo) => 4,
            None => 2,
        };
        let mut planar = [[0.0; BLOCK_FRAMES]; 4];
        crate::backend::write_sidechain(&mut planar[2..channels], sidechain);
        for (frame, [left, right]) in input.iter().copied().enumerate() {
            planar[0][frame] = left;
            planar[1][frame] = right;
        }
        self.input_events.clear();
        for message in midi {
            let offset = message.frame_offset as usize;
            let [status, key, velocity] = message.data;
            let event = match message.note_id {
                Some(id) => {
                    let note = Note::new(status & 0x0f, key, f64::from(velocity) / 127.0)
                        .with_id(id as u32);
                    let data = if status & 0xf0 == 0x90 && velocity > 0 {
                        EventData::NoteOn(note)
                    } else {
                        EventData::NoteOff(note)
                    };
                    Event::new(offset, data)
                }
                None => Event::midi(offset, message.data),
            };
            self.input_events
                .push(event)
                .map_err(|_| PluginError::InvalidRequest("VST3 event input capacity exceeded"))?;
        }
        let audio_input = planar.each_ref().map(|channel| channel.as_slice());
        let mut output = [[0.0_f32; BLOCK_FRAMES]; 2];
        let [left, right] = &mut output;
        Process::<f32>::process(
            &mut self.plugin,
            &self.context,
            if self.info.instrument {
                &[]
            } else {
                &audio_input[..channels]
            },
            &mut [left, right],
            &automation,
            &self.input_events,
            &mut self.output_events,
        )
        .map_err(native_error)?;
        if output.iter().flatten().any(|value| !value.is_finite()) {
            return Err(PluginError::Protocol("non-finite VST3 output"));
        }
        self.sleep_status.native_blocks = self.sleep_status.native_blocks.saturating_add(1);
        if quiet && output.iter().flatten().all(|sample| sample.abs() < 1e-8) {
            self.quiet_frames = self.quiet_frames.saturating_add(BLOCK_FRAMES as u64);
        } else {
            self.wake_processing();
        }
        Ok(std::array::from_fn(|index| {
            [output[0][index], output[1][index]]
        }))
    }

    fn parameter(&mut self, id: u32) -> Result<f32, PluginError> {
        let value = self
            .plugin
            .parameter_value(u64::from(id))
            .map_err(native_error)?;
        value
            .filter(|value| (0.0..=1.0).contains(value))
            .map(|value| value as f32)
            .ok_or(PluginError::Rejected(
                "VST3 parameter is unavailable".into(),
            ))
    }

    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), PluginError> {
        self.validate_value(id, value)?;
        self.note_touch();
        let result = self.plugin.set_parameter(u64::from(id), f64::from(value));
        // The library reports the host's own change like an edit in the plug-in's editor.
        let _ = self.plugin.take_parameter_events();
        result.map_err(native_error)?;
        self.wake_processing();
        Ok(())
    }

    fn parameter_text(&mut self, id: u32) -> Result<String, PluginError> {
        let id = u64::from(id);
        let value = self
            .plugin
            .parameter_value(id)
            .map_err(native_error)?
            .filter(|value| (0.0..=1.0).contains(value))
            .ok_or_else(|| PluginError::Rejected("VST3 parameter is unavailable".into()))?;
        self.plugin
            .parameter_text(id, value)
            .map_err(|error| PluginError::Rejected(error.to_string()))
    }

    fn take_editor_signals(&mut self) -> EditorMoves {
        self.note_touch();
        std::mem::take(&mut self.signals)
    }

    fn take_last_touched(&mut self) -> Option<u32> {
        self.note_touch();
        self.touched.take()
    }

    fn set_automatic_sleep(&mut self, automatic: bool) -> Result<(), PluginError> {
        self.sleep_status.automatic = automatic;
        self.wake_processing();
        Ok(())
    }

    fn processing_status(&self) -> Option<ProcessingStatus> {
        Some(self.sleep_status)
    }

    fn set_editor_visible(&mut self, visible: bool) {
        self.sleep_status.held_by_editor = visible;
        if visible {
            self.wake_processing();
        }
    }

    fn state(&mut self) -> Result<PluginState, PluginError> {
        let state = self
            .plugin
            .save_state(StatePurpose::Project)
            .map_err(native_error)?;
        PluginState::from_bytes(self.info.descriptor.id, state.to_bytes())
    }

    fn restore(&mut self, state: &PluginState) -> Result<(), PluginError> {
        state.validate_for(self.info.descriptor.id)?;
        let state = restore::decode(self.plugin.info(), state.as_bytes())?;
        self.plugin
            .restore_state(&state, StatePurpose::Project)
            .map_err(native_error)?;
        // VST3 exposes the restored preset's latency after the processor activates again.
        self.reset()?;
        self.info.latency_frames = Process::<f32>::latency(&self.plugin).map_err(native_error)?;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), PluginError> {
        self.wake_processing();
        self.plugin.reset().map_err(native_error)
    }

    fn set_offline(&mut self, offline: bool) -> Result<(), PluginError> {
        let mode = if offline {
            ProcessMode::Offline
        } else {
            ProcessMode::Realtime
        };
        if mode != self.config.mode {
            let config = self.config.with_mode(mode);
            self.info.descriptor.sidechain = prepare(&mut self.plugin, &config)?;
            let latency_frames = Process::<f32>::latency(&self.plugin).map_err(native_error)?;
            self.config = config;
            self.info.latency_frames = latency_frames;
            self.wake_processing();
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn attach_editor(&mut self, view: &Retained<NSView>) -> Result<(u32, u32), PluginError> {
        if MainThreadMarker::new().is_none() || view.window().is_none() {
            return Err(PluginError::Protocol(
                "VST3 Cocoa attachment needs an owned main-thread view",
            ));
        }
        self.wake_processing();
        let parent = Retained::as_ptr(view).cast_mut().cast();
        let view = view.clone();
        let resize = Box::new(move |width, height| {
            if MainThreadMarker::new().is_none() {
                return false;
            }
            let size = NSSize::new(f64::from(width), f64::from(height));
            if !crate::editor::valid_size(size) {
                return false;
            }
            let Some(window) = view.window() else {
                return false;
            };
            window.setContentSize(size);
            window
                .contentView()
                .is_some_and(|content| content.frame().size == size)
        });
        // The plug frame retains the closure and its Cocoa view until close_editor detaches.
        let result = unsafe { HostedPlugin::open_editor(&mut self.plugin, parent, resize) }
            .map_err(native_error)?;
        if let EditorView::Embedded { width, height } = result {
            return Ok((width, height));
        }
        self.detach_editor();
        Err(PluginError::Rejected(
            "only embedded Cocoa VST3 editors are supported".into(),
        ))
    }

    #[cfg(not(target_os = "macos"))]
    fn attach_editor(&mut self, parent: &crate::editor::Parent) -> Result<(), PluginError> {
        self.wake_processing();
        let handle = parent.handle();
        let view = parent.clone();
        let resize = Box::new(move |width, height| view.resize(width, height));
        // The worker detaches the plug view before letting go of its HWND or X11 parent.
        let result = unsafe { HostedPlugin::open_editor(&mut self.plugin, handle, resize) }
            .map_err(native_error)?;
        match result {
            EditorView::Embedded { width, height } if parent.resize(width, height) => Ok(()),
            _ => Err(PluginError::Rejected(
                "Invalid embedded VST3 editor size".into(),
            )),
        }
    }

    fn idle_editor(&mut self) {
        self.plugin.idle();
    }

    fn detach_editor(&mut self) {
        self.wake_processing();
        self.plugin.close_editor();
    }

    fn close(mut self: Box<Self>) -> Result<(), PluginError> {
        self.detach_editor();
        self.plugin.unprepare();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_requires_reported_tail_and_applied_latency() {
        let timing = PluginTiming::new(96, Tail::Samples(576_000));
        assert_eq!(required_quiet_frames(48_000.0, timing), Some(576_096));

        let mut timing = PluginTiming::new(0, Tail::Infinite);
        assert_eq!(required_quiet_frames(48_000.0, timing), None);
        timing.tail = Tail::Samples(0);
        timing.latency_changed = true;
        assert_eq!(required_quiet_frames(48_000.0, timing), None);
        timing.latency_changed = false;
        timing.restart_required = true;
        assert_eq!(required_quiet_frames(48_000.0, timing), None);
    }
}
