// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_effects::{Frame, ProcessContext};

use crate::{Child, RackError};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HostedTelemetry {
    pub inserts: u64,
    pub unavailable: u64,
    pub underruns: u64,
    pub late_blocks: u64,
    pub minimum_pipeline_frames: u64,
}

impl HostedTelemetry {
    pub fn merge(&mut self, other: Self) {
        self.inserts = self.inserts.saturating_add(other.inserts);
        self.unavailable = self.unavailable.saturating_add(other.unavailable);
        self.underruns = self.underruns.saturating_add(other.underruns);
        self.late_blocks = self.late_blocks.saturating_add(other.late_blocks);
        self.minimum_pipeline_frames =
            match (self.minimum_pipeline_frames, other.minimum_pipeline_frames) {
                (0, frames) | (frames, 0) => frames,
                (left, right) => left.min(right),
            };
    }
}

/// Address of an audio effect within an already validated rack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HostedEffectAddress {
    pub drum: Option<usize>,
    pub chain: usize,
    pub slot: usize,
}

/// An explicitly prepared plugin backend for one chain insert.
/// The caller chooses a worker appropriate for the render mode.
pub trait HostedEffect: Send + std::any::Any {
    fn identifier(&self) -> &str;
    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>);
    fn latency_frames(&self) -> usize;
    /// The part of the latency that the worker adds and the plug-in does not report.
    fn pipeline_frames(&self) -> usize {
        0
    }
    fn reset(&mut self);
    /// Validates and reserves a saved rack parameter index during graph preparation.
    fn bind_macro_parameter(&mut self, _index: u32) -> bool {
        false
    }
    /// Updates a bound macro target on the audio thread.
    fn set_macro_parameter(&mut self, _index: u32, _value: f32) {}
    /// The normalized default of a saved parameter index, or `None` when a cable cannot reach it.
    fn cv_default(&self, _index: u32) -> Option<f32> {
        None
    }
    /// Reserves a parameter for a cable during graph preparation, with its normalized base.
    fn bind_cv(&mut self, _index: u32, _base: f32) {}
    /// Updates a reserved parameter on the audio thread. The value is normalized.
    fn set_cv(&mut self, _index: u32, _value: f32) {}
    /// Sets the value of a macro when the graph starts. The host may keep a value of its own.
    fn start_macro_parameter(&mut self, index: u32, value: f32) {
        self.set_macro_parameter(index, value);
    }
    fn can_continue_from(&self, _previous: &dyn HostedEffect) -> bool {
        false
    }
    fn continue_from(&mut self, _previous: &mut dyn HostedEffect) {}
    fn is_prepared_live(&self) -> bool {
        true
    }
    fn telemetry(&self) -> HostedTelemetry {
        HostedTelemetry::default()
    }
}

pub type HostedEffects = BTreeMap<HostedEffectAddress, Box<dyn HostedEffect>>;

pub(crate) fn take(
    hosts: &mut HostedEffects,
    address: HostedEffectAddress,
    child: &Child,
) -> Result<Option<Box<dyn HostedEffect>>, RackError> {
    let Some(host) = hosts.remove(&address) else {
        return Ok(None);
    };
    if child.bypassed || child.kind != -1 || child.plugin_id != host.identifier() {
        return Err(RackError::Invalid(
            "hosted effect binding does not match rack child",
        ));
    }
    Ok(Some(host))
}

/// Address of a hosted instrument at a playable chain or drum pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HostedInstrumentAddress {
    pub drum: Option<usize>,
    pub chain: usize,
}

pub trait HostedInstrument: Send + std::any::Any {
    /// The normalized default of a saved parameter index, or `None` when a cable cannot reach it.
    fn cv_default(&self, _index: u32) -> Option<f32> {
        None
    }
    /// Reserves a parameter for a cable during graph preparation, with its normalized base.
    fn bind_cv(&mut self, _index: u32, _base: f32) {}
    /// Updates a reserved parameter on the audio thread. The value is normalized.
    fn set_cv(&mut self, _index: u32, _value: f32) {}
    fn bind_macro_parameter(&mut self, _index: u32) -> bool {
        false
    }
    fn set_macro_parameter(&mut self, _index: u32, _value: f32) {}
    /// Sets the value of a macro when the graph starts. The host may keep a value of its own.
    fn start_macro_parameter(&mut self, index: u32, value: f32) {
        self.set_macro_parameter(index, value);
    }
    fn identifier(&self) -> &str;
    fn process(
        &mut self,
        frames: &mut [Frame],
        events: &[ndms_midi::MidiEvent],
        context: ProcessContext<'_>,
    );
    fn process_with_routes(
        &mut self,
        frames: &mut [Frame],
        events: &[ndms_midi::MidiEvent],
        context: ProcessContext<'_>,
        _timeline: Option<&ndms_midi::MidiTimeline>,
    ) {
        self.process(frames, events, context);
    }
    fn latency_frames(&self) -> usize;
    /// The part of the latency that the worker adds and the plug-in does not report.
    fn pipeline_frames(&self) -> usize {
        0
    }
    fn reset(&mut self);
    fn can_continue_from(&self, _previous: &dyn HostedInstrument) -> bool {
        false
    }
    fn continue_from(&mut self, _previous: &mut dyn HostedInstrument) {}
    fn is_prepared_live(&self) -> bool {
        false
    }
    fn telemetry(&self) -> HostedTelemetry {
        HostedTelemetry::default()
    }
}

pub type HostedInstruments = BTreeMap<HostedInstrumentAddress, Box<dyn HostedInstrument>>;

/// In-process DSP supplied only for an individually approved rack insert.
pub trait CustomEffect: ndms_effects::Processor {
    fn same_grant(&self, previous: &dyn CustomEffect) -> bool;
    fn faulted(&self) -> bool;
    /// The saved value of a knob from 0 to 1. `None` means that the script has no such knob.
    fn normalized_parameter(&self, _slot: u32) -> Option<f32> {
        None
    }
    /// Restore any non-driven parameter whose running value differs from `authored`.
    fn restore_parameters_from(
        &mut self,
        _authored: &dyn CustomEffect,
        _driven: &dyn Fn(u32) -> bool,
    ) -> bool {
        false
    }
}

#[derive(Default)]
pub struct RackHosts {
    pub custom: BTreeMap<HostedEffectAddress, Box<dyn CustomEffect>>,
    pub allow_unavailable: bool,
    /// Lines the chains up as if the plug-ins ran in this process. Workers add time that a plug-in
    /// does not report, and Nota has no such time. A live graph leaves this off, because a plug-in
    /// that attaches must not move the sound that already plays.
    pub align_workers: bool,
    pub mosaic: Option<ndms_instruments::MosaicLoader>,
    pub effects: HostedEffects,
    pub instruments: HostedInstruments,
}
