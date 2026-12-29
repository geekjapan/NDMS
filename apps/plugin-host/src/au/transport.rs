// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{GLOBAL, Instance, PluginError, PluginTransport, RenderContext, status};
use objc2_audio_toolbox::*;
use std::{ffi::c_void, mem::size_of, ptr};

#[derive(Clone, Copy)]
pub(super) struct TransportFrame {
    position: PluginTransport,
    changed: bool,
}

impl TransportFrame {
    pub(super) fn new(current: Option<PluginTransport>, previous: Option<PluginTransport>) -> Self {
        let changed = current.map_or(previous.is_some(), |position| {
            position.changed_since(previous)
        });
        Self {
            position: current.unwrap_or(PluginTransport {
                sample_position: 0,
                beat_position: 0.,
                tempo: 120.,
                numerator: 4,
                denominator: 4,
                playing: false,
                loop_region: None,
            }),
            changed,
        }
    }
}

fn callbacks(context: *mut c_void) -> HostCallbackInfo {
    HostCallbackInfo {
        hostUserData: context,
        beatAndTempoProc: Some(beat_and_tempo),
        musicalTimeLocationProc: Some(musical_time),
        transportStateProc: Some(transport_state),
        transportStateProc2: Some(transport_state2),
    }
}

pub(super) fn install(instance: &Instance, context: *mut c_void) -> Result<(), PluginError> {
    let info = callbacks(context);
    let result = unsafe {
        AudioUnitSetProperty(
            instance.0,
            kAudioUnitProperty_HostCallbacks,
            GLOBAL,
            0,
            ptr::from_ref(&info).cast(),
            size_of::<HostCallbackInfo>() as u32,
        )
    };
    if result == kAudioUnitErr_InvalidProperty || result == kAudioUnitErr_PropertyNotWritable {
        return Ok(());
    }
    status("AudioUnitSetProperty HostCallbacks", result)
}

// AUv2 calls these functions only within AudioUnitRender and supplies the live context pointer.
unsafe fn active_transport(context: *mut c_void) -> Option<(TransportFrame, f64)> {
    let context = unsafe { context.cast::<RenderContext>().as_ref() }?;
    Some((context.call.get()?.transport, context.sample_rate))
}

// AUv2 permits any output to be omitted. Write through raw pointers so outputs may alias.
unsafe fn write_output<T>(output: *mut T, value: T) {
    if !output.is_null() {
        unsafe { output.write(value) };
    }
}

unsafe extern "C-unwind" fn beat_and_tempo(
    context: *mut c_void,
    beat: *mut f64,
    tempo: *mut f64,
) -> i32 {
    let Some((frame, _)) = (unsafe { active_transport(context) }) else {
        return kAudioUnitErr_CannotDoInCurrentContext;
    };
    unsafe {
        write_output(beat, frame.position.beat_position);
        write_output(tempo, frame.position.tempo);
    }
    0
}

unsafe extern "C-unwind" fn musical_time(
    context: *mut c_void,
    next_beat_samples: *mut u32,
    numerator: *mut f32,
    denominator: *mut u32,
    downbeat: *mut f64,
) -> i32 {
    let Some((frame, sample_rate)) = (unsafe { active_transport(context) }) else {
        return kAudioUnitErr_CannotDoInCurrentContext;
    };
    let position = frame.position;
    let beats_to_next = 1.0 - (position.beat_position - position.beat_position.floor());
    let next_beat = (beats_to_next * (60.0 * sample_rate) / position.tempo).round() as u32;
    unsafe {
        write_output(next_beat_samples, next_beat);
        write_output(numerator, position.numerator as f32);
        write_output(denominator, position.denominator);
        write_output(downbeat, position.bar_start());
    }
    0
}

unsafe extern "C-unwind" fn transport_state(
    context: *mut c_void,
    playing: *mut u8,
    changed: *mut u8,
    sample_position: *mut f64,
    cycling: *mut u8,
    cycle_start: *mut f64,
    cycle_end: *mut f64,
) -> i32 {
    unsafe {
        transport_state2(
            context,
            playing,
            ptr::null_mut(),
            changed,
            sample_position,
            cycling,
            cycle_start,
            cycle_end,
        )
    }
}

unsafe extern "C-unwind" fn transport_state2(
    context: *mut c_void,
    playing: *mut u8,
    recording: *mut u8,
    changed: *mut u8,
    sample_position: *mut f64,
    cycling: *mut u8,
    cycle_start: *mut f64,
    cycle_end: *mut f64,
) -> i32 {
    let Some((frame, _)) = (unsafe { active_transport(context) }) else {
        return kAudioUnitErr_CannotDoInCurrentContext;
    };
    let position = frame.position;
    let [start, end] = position.loop_region.map_or([0., 0.], |region| region.beats);
    unsafe {
        write_output(playing, u8::from(position.playing));
        write_output(recording, 0);
        write_output(changed, u8::from(frame.changed));
        write_output(sample_position, position.sample_position as f64);
        write_output(cycling, u8::from(position.loop_region.is_some()));
        write_output(cycle_start, start);
        write_output(cycle_end, end);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{au::Unit, backend::PluginBackend};
    use ndms_plugins::{BLOCK_FRAMES, PluginId, PluginLoop};
    use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
    use std::{cell::Cell, ptr::NonNull, rc::Rc};

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    struct Reading {
        sample_time: f64,
        frames: u32,
        beat: f64,
        tempo: f64,
        next_beat_samples: u32,
        numerator: f32,
        denominator: u32,
        downbeat: f64,
        sample: f64,
        playing: u8,
        recording: u8,
        changed: u8,
        cycling: u8,
        cycle: [f64; 2],
        legacy: [u8; 3],
        statuses: [i32; 4],
    }

    struct Probe {
        host: HostCallbackInfo,
        reading: Cell<Option<Reading>>,
    }

    unsafe extern "C-unwind" fn observe_render(
        context: NonNull<c_void>,
        flags: NonNull<AudioUnitRenderActionFlags>,
        time: NonNull<AudioTimeStamp>,
        _bus: u32,
        frames: u32,
        _buffers: *mut AudioBufferList,
    ) -> i32 {
        if !unsafe { flags.as_ref() }
            .contains(AudioUnitRenderActionFlags::UnitRenderAction_PreRender)
        {
            return 0;
        }
        let probe = unsafe { context.cast::<Probe>().as_ref() };
        let host = probe.host;
        let mut r = Reading {
            sample_time: unsafe { time.as_ref() }.mSampleTime,
            frames,
            recording: 1,
            ..Reading::default()
        };
        let [start, end] = &mut r.cycle;
        let [playing, changed, cycling] = &mut r.legacy;
        let (
            Some(beat_and_tempo),
            Some(musical_time),
            Some(transport_state),
            Some(transport_state2),
        ) = (
            host.beatAndTempoProc,
            host.musicalTimeLocationProc,
            host.transportStateProc,
            host.transportStateProc2,
        )
        else {
            return kAudioUnitErr_NoConnection;
        };
        let ctx = host.hostUserData;
        r.statuses = unsafe {
            [
                beat_and_tempo(ctx, &mut r.beat, &mut r.tempo),
                musical_time(
                    ctx,
                    &mut r.next_beat_samples,
                    &mut r.numerator,
                    &mut r.denominator,
                    &mut r.downbeat,
                ),
                transport_state(
                    ctx,
                    playing,
                    changed,
                    ptr::null_mut(),
                    cycling,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                transport_state2(
                    ctx,
                    &mut r.playing,
                    &mut r.recording,
                    &mut r.changed,
                    &mut r.sample,
                    &mut r.cycling,
                    start,
                    end,
                ),
            ]
        };
        probe.reading.set(Some(r));
        0
    }

    #[test]
    fn host_clock_callbacks_during_stock_render() {
        #[expect(
            clippy::needless_late_init,
            reason = "the observer must outlive native disposal on unwind"
        )]
        let probe;
        let mut unit = Unit::open(PluginId::AppleLowPass, 48_000.0).unwrap();
        // Apple LowPass supports reading back its installed callback table.
        let host = unsafe {
            unit.instance
                .get::<HostCallbackInfo>(kAudioUnitProperty_HostCallbacks, GLOBAL, 0)
        }
        .unwrap();
        assert_eq!(
            host.hostUserData,
            Rc::as_ptr(&unit.context).cast_mut().cast()
        );
        probe = Probe {
            host,
            reading: Cell::new(None),
        };
        let read_tempo = host.beatAndTempoProc.unwrap();
        let mut tempo = -1.;
        assert_eq!(
            unsafe { read_tempo(host.hostUserData, ptr::null_mut(), &mut tempo) },
            kAudioUnitErr_CannotDoInCurrentContext
        );
        assert_eq!(tempo, -1.);
        let user_data = ptr::from_ref(&probe).cast_mut().cast();
        assert_eq!(
            unsafe {
                AudioUnitAddRenderNotify(unit.native_handle(), Some(observe_render), user_data)
            },
            0
        );

        let mut input = [[0.; 2]; BLOCK_FRAMES];
        input[0][0] = 0.5;
        let mut render_position = 0.;
        let mut render = |unit: &mut Unit, transport| {
            PluginBackend::set_transport(unit, transport);
            let output = PluginBackend::process(unit, &input, None, &[], &[]).unwrap();
            assert!(output.iter().any(|frame| frame[0].abs() > 0.));
            let read = probe
                .reading
                .take()
                .expect("stock unit pre-render callback");
            assert_eq!(read.statuses, [0; 4]);
            assert_eq!(read.frames, 64);
            assert_eq!(read.sample_time, render_position);
            render_position += 64.;
            assert_eq!(read.recording, 0);
            assert_eq!(read.legacy, [read.playing, read.changed, read.cycling]);
            read
        };

        let loop_end = 5.25 + 128. / 24_000.;
        let loop_region = Some(PluginLoop {
            beats: [1.25, loop_end],
            samples: [30_000, 126_128],
        });
        let mut position = PluginTransport {
            beat_position: 5.25,
            sample_position: 126_000,
            tempo: 120.,
            numerator: 7,
            denominator: 8,
            playing: true,
            loop_region,
        };
        let first = render(&mut unit, Some(position));
        assert_eq!(
            (first.beat, first.tempo, first.sample),
            (5.25, 120., 126_000.)
        );
        assert_eq!(
            (
                first.next_beat_samples,
                first.numerator,
                first.denominator,
                first.downbeat
            ),
            (18_000, 7., 8, 3.5)
        );
        assert_eq!(
            (first.playing, first.changed, first.cycling, first.cycle),
            (1, 1, 1, [1.25, loop_end])
        );

        position.sample_position += 64;
        position.beat_position += 64. / 24_000.;
        let continuous = render(&mut unit, Some(position));
        assert_eq!(
            (
                continuous.changed,
                continuous.sample,
                continuous.next_beat_samples
            ),
            (0, 126_064., 17_936)
        );

        position.sample_position = 30_000;
        position.beat_position = 1.25;
        let wrapped = render(&mut unit, Some(position));
        assert_eq!(
            (wrapped.beat, wrapped.tempo, wrapped.sample),
            (1.25, 120., 30_000.)
        );
        assert_eq!(
            (wrapped.next_beat_samples, wrapped.downbeat, wrapped.changed),
            (18_000, 0., 1)
        );

        position.sample_position += 64;
        position.beat_position += 64. / 24_000.;
        position.tempo = 150.;
        let tempo_change = render(&mut unit, Some(position));
        assert_eq!(
            (
                tempo_change.tempo,
                tempo_change.next_beat_samples,
                tempo_change.changed
            ),
            (150., 14_349, 0)
        );

        position.playing = false;
        assert_eq!(render(&mut unit, Some(position)).changed, 1);
        let stopped = render(&mut unit, Some(position));
        assert_eq!(
            (stopped.playing, stopped.changed, stopped.sample),
            (0, 0, 30_064.)
        );

        position.loop_region = None;
        let no_loop = render(&mut unit, Some(position));
        assert_eq!(
            (no_loop.changed, no_loop.cycling, no_loop.cycle),
            (1, 0, [0., 0.])
        );

        let fallback = render(&mut unit, None);
        assert_eq!(
            (
                fallback.beat,
                fallback.tempo,
                fallback.next_beat_samples,
                fallback.numerator,
                fallback.denominator,
                fallback.downbeat
            ),
            (0., 120., 24_000, 4., 4, 0.)
        );
        assert_eq!(
            (fallback.sample, fallback.playing, fallback.changed),
            (0., 0, 1)
        );
        assert_eq!(render(&mut unit, None).changed, 0);
        assert_eq!(render(&mut unit, Some(position)).changed, 1);

        PluginBackend::reset(&mut unit).unwrap();
        PluginBackend::process(&mut unit, &input, None, &[], &[]).unwrap();
        let reset = probe.reading.take().unwrap();
        assert_eq!(reset.statuses, [0; 4]);
        assert_eq!((reset.sample, reset.tempo, reset.changed), (0., 120., 0));
        assert_eq!(
            unsafe { read_tempo(host.hostUserData, ptr::null_mut(), ptr::null_mut()) },
            kAudioUnitErr_CannotDoInCurrentContext
        );
        assert_eq!(
            unsafe {
                AudioUnitRemoveRenderNotify(unit.native_handle(), Some(observe_render), user_data)
            },
            0
        );
        unit.close().unwrap();
    }
}
