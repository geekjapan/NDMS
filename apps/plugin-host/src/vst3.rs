// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::Path, rc::Rc};

use ndms_plugins::{
    AudioBlock, BLOCK_FRAMES, ParameterEvent, ParameterInfo, ParameterTiming, PluginDescriptor,
    PluginError, PluginId, PluginInfo, PluginState, wire::MAX_EVENTS,
};
use plughost_core::{
    AutomationEvent, BlockContext, Events, HostIdentity, Layout, ParameterChange, ProcessConfig,
    ProcessMode, SampleFormat, StatePurpose, render::Process,
};
use plughost_formats::{
    HostedPlugin,
    vst3::{Module, Plugin},
};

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
        let config = ProcessConfig::new(
            f64::from(sample_rate),
            BLOCK_FRAMES,
            SampleFormat::F32,
            Layout::Stereo,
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
        let mut output = [[0.0_f32; BLOCK_FRAMES]; 2];
        let [left, right] = &mut output;
        Process::<f32>::process(
            &mut self.plugin,
            &BlockContext::new(BLOCK_FRAMES),
            &[&planar[0], &planar[1]],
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

    fn close(mut self: Box<Self>) -> Result<(), PluginError> {
        self.plugin.unprepare();
        Ok(())
    }
}
