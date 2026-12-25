// SPDX-License-Identifier: AGPL-3.0-only
// ABI signatures follow Nota's public nota_engine.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod preview;

use std::{
    ffi::{CStr, c_char},
    path::Path,
};

use ndms_engine::{LiveMidiEvent, Renderer};
use ndms_io::{Output, OutputConfig, OutputProblem, OutputSettings};
use ndms_project::ProjectDocument;
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError};
use ndms_transport::TempoMap;

use crate::{NotaEngine, NotaResult, access, change, state::Engine};

#[derive(Default)]
pub(crate) struct Runtime {
    preview: preview::Preview,
    output: Option<Output>,
    revision: u64,
    retired_xruns: u64,
}

impl Runtime {
    pub(crate) fn start(
        &mut self,
        document: &ProjectDocument,
        settings: &OutputSettings,
        beat: f64,
        playing: bool,
        restart: bool,
    ) -> Result<(), NotaResult> {
        if self.running() && !restart {
            return Ok(());
        }
        let negotiation = Output::negotiate(settings).map_err(|_| NotaResult::AudioDevice)?;
        let rate = negotiation.config().sample_rate;
        let tempo =
            TempoMap::from_manifest(document.manifest()).map_err(|_| NotaResult::InvalidArg)?;
        let mut renderer = Renderer::prepare(document, rate).map_err(|_| NotaResult::InvalidArg)?;
        renderer.seek(tempo.beat_to_frame(beat, rate));
        let stamp = self.next_stamp()?;
        self.stop();
        let mut mixer = self.preview.attach(rate);
        let opened = negotiation.open_prepared_with_mix(
            renderer,
            stamp,
            Some(Box::new(move |frames| mixer.render(frames))),
        );
        let mut output = match opened {
            Ok(output) => output,
            Err(_) => {
                self.preview.detach();
                return Err(NotaResult::AudioDevice);
            }
        };
        if playing {
            output.control().play();
        }
        self.revision = stamp.revision;
        self.output = Some(output);
        Ok(())
    }

    fn next_stamp(&self) -> Result<GraphStamp, NotaResult> {
        Ok(GraphStamp {
            generation: 1,
            revision: self.revision.checked_add(1).ok_or(NotaResult::Unknown)?,
        })
    }

    pub(crate) fn stop(&mut self) -> Option<(u64, u32)> {
        let position = self.position();
        if let Some(output) = self.output.take() {
            self.retired_xruns = self.retired_xruns.saturating_add(output.xrun_count());
            drop(output);
        }
        self.preview.detach();
        position
    }

    pub(crate) fn running(&self) -> bool {
        self.output.as_ref().is_some_and(Output::is_available)
    }

    /// Preserve the distinction between offline mode and an output that became unavailable.
    pub(crate) fn route_live_midi(
        &mut self,
        events: &[LiveMidiEvent],
    ) -> Option<Result<(), NotaResult>> {
        let output = self.output.as_mut()?;
        if !output.is_available() {
            return Some(Err(NotaResult::AudioDevice));
        }
        let stamp = GraphStamp {
            generation: 1,
            revision: self.revision,
        };
        Some(submit_live_midi(output.control(), stamp, events))
    }

    pub(crate) fn live_midi_controller(
        &mut self,
        track: usize,
        controller: u8,
    ) -> Option<Option<f32>> {
        let output = self.output.as_mut()?;
        Some(if output.is_available() {
            output.control().delivered_controller(track, controller)
        } else {
            None
        })
    }

    pub(crate) fn device_event(&self) -> i32 {
        match self
            .output
            .as_ref()
            .and_then(|output| output.status().problem)
        {
            Some(OutputProblem::DeviceChanged | OutputProblem::StreamInvalidated) => 1,
            Some(OutputProblem::DeviceUnavailable | OutputProblem::Backend) => 2,
            _ => 0,
        }
    }

    fn sample_rate(&self) -> u32 {
        self.output
            .as_ref()
            .filter(|output| output.is_available())
            .map_or(0, Output::sample_rate)
    }

    pub(crate) fn output_config(&self) -> Option<OutputConfig> {
        self.output
            .as_ref()
            .filter(|output| output.is_available())
            .map(|output| output.config().clone())
    }

    pub(crate) fn position(&self) -> Option<(u64, u32)> {
        let output = self.output.as_ref()?;
        let snapshot = output.snapshot();
        (!snapshot.closed && !snapshot.faulted).then_some((snapshot.position, snapshot.sample_rate))
    }

    pub(crate) fn set_playing(&mut self, playing: bool) {
        let Some(output) = &mut self.output else {
            return;
        };
        if playing {
            output.control().play();
        } else {
            let frame = output.snapshot().position;
            output.control().stop();
            output.control().seek(frame);
        }
    }

    pub(crate) fn seek(&mut self, beat: f64, tempo: &TempoMap) {
        if let Some(output) = &mut self.output {
            let frame = tempo.beat_to_frame(beat, output.sample_rate());
            output.control().seek(frame);
        }
    }

    pub(crate) fn publish(&mut self, document: &ProjectDocument) -> Result<(), NotaResult> {
        let stamp = self.next_stamp()?;
        let Some(output) = &mut self.output else {
            return Ok(());
        };
        output.control().reclaim();
        self.preview.reclaim();
        let renderer = Renderer::prepare(document, output.sample_rate())
            .map_err(|_| NotaResult::InvalidArg)?;
        output
            .control()
            .publish(stamp, renderer)
            .map_err(|_| NotaResult::Unknown)?;
        self.revision = stamp.revision;
        Ok(())
    }

    pub(crate) fn reset(&mut self, document: &ProjectDocument) {
        self.preview.stop();
        self.preview.set_tone(false);
        if self.publish(document).is_err() {
            self.stop();
        }
        if let Some(output) = &mut self.output {
            output.control().stop();
        }
    }

    pub(crate) fn xrun_count(&self) -> u64 {
        self.retired_xruns
            .saturating_add(self.output.as_ref().map_or(0, Output::xrun_count))
    }

    fn xrun_selftest(&mut self) -> bool {
        if let Some(output) = &self.output {
            output.xrun_selftest()
        } else if ndms_io::xrun_counter_selftest() {
            self.retired_xruns = self.retired_xruns.saturating_add(1);
            true
        } else {
            false
        }
    }

    fn graph_retire_selftest(&self, document: &ProjectDocument) -> bool {
        if self.running() {
            return false;
        }
        let rate = 48_000;
        let Ok(initial) = Renderer::prepare(document, rate) else {
            return false;
        };
        let Ok(replacement) = Renderer::prepare(document, rate) else {
            return false;
        };
        let first = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let next = GraphStamp {
            generation: 1,
            revision: 1,
        };
        let (mut control, mut endpoint) = ndms_realtime::connect(initial, first);
        if control.publish(next, replacement).is_err() || control.reclaim() != 0 {
            return false;
        }
        let mut block = [[0.0; 2]; 64];
        endpoint.process(&mut block);
        endpoint.process(&mut block);
        control.snapshot().stamp == next && control.reclaim() == 1 && control.reclaim() == 0
    }

    fn cpu_load(&self) -> f32 {
        self.output
            .as_ref()
            .filter(|output| output.is_available())
            .map_or(0.0, Output::cpu_load)
    }
}

fn submit_live_midi(
    control: &mut Control,
    stamp: GraphStamp,
    events: &[LiveMidiEvent],
) -> Result<(), NotaResult> {
    control
        .enqueue_live_midi(stamp, events)
        .map_err(|error| match error {
            LiveMidiSubmitError::Closed => NotaResult::AudioDevice,
            LiveMidiSubmitError::Stale | LiveMidiSubmitError::Full => NotaResult::Unknown,
        })
}

impl Engine {
    pub(crate) fn start_runtime(&mut self, restart: bool) -> Result<(), NotaResult> {
        let settings = self.audio.output_settings()?;
        let document = self.document().clone();
        let beat = self.position();
        let playing = self.playing();
        if let Err(error) = self
            .runtime
            .start(&document, &settings, beat, playing, restart)
        {
            self.audio.set_output_state(
                self.runtime.output_config(),
                "Audio output could not be started".into(),
                false,
                false,
            );
            return Err(error);
        }
        let config = self
            .runtime
            .output_config()
            .ok_or(NotaResult::AudioDevice)?;
        self.set_mode(false, Some(config.sample_rate))?;
        self.audio
            .set_output_state(Some(config), String::new(), false, false);
        Ok(())
    }

    pub(crate) fn stop_runtime(&mut self) {
        if let Some((frame, rate)) = self.runtime.stop() {
            let beat = self.beat_at_seconds(frame as f64 / f64::from(rate));
            let _ = self.seek(beat);
        }
        self.audio
            .set_output_state(None, String::new(), false, false);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_start(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| engine.start_runtime(false))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_stop(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| {
        engine.stop_runtime();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_test_tone(handle: *mut NotaEngine, enabled: i32) -> NotaResult {
    change(handle, |engine| {
        engine.runtime.preview.set_tone(enabled != 0);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_frequency(handle: *mut NotaEngine, hz: f32) -> NotaResult {
    change(handle, |engine| {
        if !(hz > 0.0 && hz <= 20_000.0) {
            return Err(NotaResult::InvalidArg);
        }
        engine.runtime.preview.set_frequency(hz);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_sample_rate(handle: *const NotaEngine) -> f64 {
    access(handle, 0.0, 0.0, |engine| {
        f64::from(engine.runtime.sample_rate())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_is_running(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| i32::from(engine.runtime.running()))
}

/// # Safety
/// A non-null path points to a readable, NUL-terminated UTF-8 string during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_preview_file(
    handle: *mut NotaEngine,
    path: *const c_char,
) -> NotaResult {
    // This entry point has the same path contract as the offset form.
    unsafe { nota_engine_preview_file_at(handle, path, 0.0) }
}

/// # Safety
/// A non-null path points to a readable, NUL-terminated UTF-8 string during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_preview_file_at(
    handle: *mut NotaEngine,
    path: *const c_char,
    start_seconds: f64,
) -> NotaResult {
    change(handle, |engine| {
        if path.is_null() {
            return Err(NotaResult::InvalidArg);
        }
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|_| NotaResult::InvalidArg)?;
        if engine.runtime.preview.file(Path::new(path), start_seconds) {
            Ok(())
        } else {
            Err(NotaResult::Unknown)
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_stop_preview(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| {
        engine.runtime.preview.stop();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_preview_active(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.runtime.preview.active())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_preview_loop(
    handle: *mut NotaEngine,
    enabled: i32,
) -> NotaResult {
    change(handle, |engine| {
        engine.runtime.preview.set_loop(enabled != 0);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_preview_gain(handle: *mut NotaEngine, gain: f32) -> NotaResult {
    change(handle, |engine| {
        if !gain.is_finite() {
            return Err(NotaResult::InvalidArg);
        }
        engine.runtime.preview.set_gain(gain);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_preview_position(handle: *const NotaEngine) -> f64 {
    access(handle, 0.0, 0.0, |engine| engine.runtime.preview.position())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_xrun_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        engine.runtime.xrun_count().min(i32::MAX as u64) as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_xrun_selftest(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.runtime.xrun_selftest())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_graph_retire_selftest(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.runtime.graph_retire_selftest(engine.document()))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_cpu_load(handle: *const NotaEngine) -> f32 {
    access(handle, 0.0, 0.0, |engine| engine.runtime.cpu_load())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_preview_selftest(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |_| i32::from(preview::selftest()))
}

#[cfg(test)]
mod live_midi_tests {
    use super::*;
    use ndms_engine::{LIVE_MIDI_CAPACITY, LiveMidiKind, MidiWireEvent};

    #[test]
    fn routes_through_stamped_control_without_opening_an_audio_device() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":0}}],
            }))
            .unwrap();
        let renderer = Renderer::prepare(&document, 48_000).unwrap();
        let stamp = GraphStamp {
            generation: 1,
            revision: 1,
        };
        let (mut control, mut endpoint) = ndms_realtime::connect(renderer, stamp);
        let event = |track| {
            LiveMidiEvent::new(MidiWireEvent {
                frame_offset: 0,
                track,
                role: 0,
                channel: 0,
                kind: LiveMidiKind::ControlChange {
                    controller: 1,
                    value: 64,
                },
            })
        };

        assert_eq!(
            submit_live_midi(
                &mut control,
                GraphStamp {
                    generation: 1,
                    revision: 0
                },
                &[event(0)]
            ),
            Err(NotaResult::Unknown)
        );
        assert_eq!(
            submit_live_midi(&mut control, stamp, &[event(0); LIVE_MIDI_CAPACITY + 1]),
            Err(NotaResult::Unknown)
        );
        submit_live_midi(&mut control, stamp, &[event(99)]).unwrap();
        endpoint.process(&mut [[0.0; 2]; 128]);
        assert_eq!(control.live_midi_stats().rejected_batches, 1);
        assert_eq!(control.delivered_controller(0, 1), None);
        submit_live_midi(&mut control, stamp, &[event(0)]).unwrap();
        endpoint.process(&mut [[0.0; 2]; 128]);
        assert_eq!(control.delivered_controller(0, 1), Some(64.0 / 127.0));

        drop(endpoint);
        assert_eq!(
            submit_live_midi(&mut control, stamp, &[event(0)]),
            Err(NotaResult::AudioDevice)
        );
        assert!(Runtime::default().route_live_midi(&[event(0)]).is_none());
    }
}
