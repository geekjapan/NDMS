// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::Path, rc::Rc};

use ndms_plugins::{
    AudioBlock, BLOCK_FRAMES, MidiEvent, ParameterEvent, ParameterInfo, ParameterTiming,
    PluginDescriptor, PluginError, PluginId, PluginInfo, PluginState,
    wire::{MAX_EVENTS, MAX_MIDI_EVENTS},
};
#[cfg(target_os = "macos")]
use objc2::{MainThreadMarker, rc::Retained};
#[cfg(target_os = "macos")]
use objc2_app_kit::NSView;
#[cfg(target_os = "macos")]
use objc2_foundation::NSSize;
use plughost_core::{
    AudioDirection, AutomationEvent, BlockContext, Event, EventData, Events, HostIdentity, Layout,
    Note, ParameterChange, PluginKind, ProcessConfig, ProcessMode, SampleFormat, StatePurpose,
    render::Process,
};
use plughost_formats::{
    HostedPlugin,
    vst3::{Module, Plugin},
};

use plughost_formats::EditorView;

use crate::backend::PluginBackend;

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
    Ok(PluginDescriptor {
        instrument: info.kind == PluginKind::Instrument,
        id: format!("vst3:{}", info.id.class_id()).parse()?,
        name: info.name.clone(),
        version: info.version.parse().unwrap_or_default(),
    })
}

pub fn scan(path: &Path) -> Result<Vec<PluginDescriptor>, PluginError> {
    let catalog = load_module(path)?
        .classes()
        .iter()
        .map(descriptor)
        .collect::<Result<Vec<_>, _>>()?;
    let mut ids = std::collections::HashSet::new();
    if catalog.iter().any(|item| !ids.insert(item.id)) {
        return Err(PluginError::Worker(
            "ambiguous VST3 class ID in the selected module".into(),
        ));
    }
    Ok(catalog)
}

pub struct Vst3Unit {
    plugin: Plugin,
    config: ProcessConfig,
    info: PluginInfo,
    input_events: Events,
    output_events: Events,
}

impl Vst3Unit {
    pub fn open(path: &Path, id: PluginId, sample_rate: u32) -> Result<Self, PluginError> {
        if !(8_000..=192_000).contains(&sample_rate) {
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
            f64::from(sample_rate),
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
        plugin.prepare(&config).map_err(native_error)?;
        let latency_frames = Process::<f32>::latency(&plugin).map_err(native_error)?;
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
            info: PluginInfo {
                descriptor: descriptor(&info)?,
                sample_rate,
                latency_frames,
                parameter_timing: ParameterTiming::SampleOffset,
                instrument,
                parameters,
            },
            input_events: Events::for_block(),
            output_events: Events::for_block(),
        })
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

    fn process(
        &mut self,
        input: &AudioBlock,
        events: &[ParameterEvent],
    ) -> Result<AudioBlock, PluginError> {
        self.process_with_midi(input, events, &[])
    }

    fn process_with_midi(
        &mut self,
        input: &AudioBlock,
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
        let mut planar = [[0.0; BLOCK_FRAMES]; 2];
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
        let audio_input: [&[f32]; 2] = [&planar[0], &planar[1]];
        let mut output = [[0.0_f32; BLOCK_FRAMES]; 2];
        let [left, right] = &mut output;
        Process::<f32>::process(
            &mut self.plugin,
            &BlockContext::new(BLOCK_FRAMES),
            if self.info.instrument {
                &[]
            } else {
                &audio_input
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
        self.plugin
            .set_parameter(u64::from(id), f64::from(value))
            .map_err(native_error)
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
        let state = plughost_core::PluginState::from_bytes(state.as_bytes())
            .map_err(|_| PluginError::InvalidState)?;
        self.plugin
            .restore_state(&state, StatePurpose::Project)
            .map_err(native_error)
    }

    fn reset(&mut self) -> Result<(), PluginError> {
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
            self.plugin.prepare(&config).map_err(native_error)?;
            self.config = config;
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
        self.plugin.close_editor();
    }

    fn close(mut self: Box<Self>) -> Result<(), PluginError> {
        self.detach_editor();
        self.plugin.unprepare();
        Ok(())
    }
}
