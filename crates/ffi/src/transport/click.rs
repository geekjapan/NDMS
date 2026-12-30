// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Click synthesis, count-in and preview behavior follow Nota ea4778c2.

use std::{
    collections::HashMap,
    ffi::{CStr, c_char},
    path::Path,
    ptr,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use ndms_engine::{ClickDestination, ClickSounds, ClickVoice, HostClick, Renderer};
use ndms_media::Audio;
use ndms_transport::{ClickAccent, MeterMap, MeterMarker};

use crate::{NotaEngine, NotaResult, access, change, guarded, state::Engine};

use super::{mapping::MappingState, presentation::Publisher};

#[repr(C)]
pub struct NotaClickSound {
    _opaque: [u8; 0],
}

static NEXT_SOUND: AtomicUsize = AtomicUsize::new(1);
static SOUNDS: LazyLock<Mutex<HashMap<usize, Arc<Audio>>>> = LazyLock::new(Mutex::default);

pub(crate) struct Runtime {
    metronome: bool,
    destination: i32,
    gain: f32,
    samples: ClickSounds,
    count_bars: i32,
    count: Option<CountIn>,
    preview: Option<Preview>,
    click: Option<Box<HostClick>>,
    meter: Option<MeterMap>,
    /// Playback moved since the click last ran.
    moved: Option<Moved>,
    snapshot: Option<Publisher>,
    pub(super) mapping: MappingState,
    pub(super) loop_record_replace: bool,
}

#[derive(Clone, Copy)]
struct CountIn {
    device_frames_per_beat: Option<f64>,
    marker: MeterMarker,
    position: f64,
    beats: f64,
    last_pulse: Option<u64>,
}

struct Preview {
    bar: u32,
    phase: f64,
    last_pulse: Option<u64>,
}

#[derive(Clone, Copy)]
struct Moved {
    /// Where playback went on from, once it has.
    beat: Option<f64>,
    /// The sounding click rings on over a new meter and the end of a count-in.
    keep_voice: bool,
}

impl CountIn {
    fn accent(&mut self, frame: usize, frames_per_beat: f64) -> Option<ClickAccent> {
        let position = self.position + frame as f64 / frames_per_beat;
        let pulse =
            position * f64::from(self.marker.pulses_per_bar()) / f64::from(self.marker.numerator);
        let pulse = (pulse + 1e-9).floor() as u64;
        (self.last_pulse.replace(pulse) != Some(pulse)).then(|| self.marker.click_accent(pulse))
    }
}

impl Preview {
    fn accent(&mut self, marker: MeterMarker, increase: f64) -> Option<ClickAccent> {
        let pulse = (self.phase * f64::from(marker.pulses_per_bar()) + 1e-9).floor() as u64;
        let click = self.last_pulse.replace(pulse) != Some(pulse);
        self.phase += increase;
        if self.phase >= 1.0 - 1e-10 {
            self.phase = (self.phase - 1.0).max(0.0);
            self.last_pulse = None;
        }
        click.then(|| marker.click_accent(pulse))
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            metronome: false,
            destination: 0,
            gain: 1.0,
            samples: [None, None],
            count_bars: 0,
            count: None,
            preview: None,
            click: None,
            meter: None,
            moved: None,
            snapshot: None,
            mapping: MappingState::default(),
            loop_record_replace: false,
        }
    }
}

impl Runtime {
    pub(crate) fn loop_record_replace(&self) -> bool {
        self.loop_record_replace
    }

    pub(crate) fn bind_snapshot(&mut self, handle: usize) -> bool {
        self.snapshot = Publisher::bind(handle);
        self.snapshot.is_some()
    }

    pub(crate) fn discontinuity(&mut self) {
        self.moved(false);
    }

    fn moved(&mut self, keep_voice: bool) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.invalidate();
        }
        self.moved = Some(Moved {
            beat: None,
            keep_voice: keep_voice && self.moved.is_none_or(|moved| moved.keep_voice),
        });
    }

    pub(crate) fn meter_changed(&mut self) {
        self.meter = None;
        self.moved(true);
    }

    pub(crate) fn playing_changed(&mut self) {
        self.discontinuity();
        self.count = None;
        self.preview = None;
    }

    pub(crate) fn reset_project(&mut self) {
        self.playing_changed();
        self.meter_changed();
        self.metronome = false;
    }

    fn destination(&self) -> ClickDestination {
        match self.destination {
            1 => ClickDestination::Cue,
            2 => ClickDestination::Both,
            _ => ClickDestination::Main,
        }
    }

    /// Take the click with the current meter, output and sounds. The caller puts it back.
    fn take_click(&mut self, engine: &Engine) -> Result<Box<HostClick>, NotaResult> {
        let rate = engine.sample_rate();
        if self.meter.is_none() {
            self.meter = Some(
                MeterMap::from_manifest(engine.document().manifest())
                    .map_err(|_| NotaResult::InvalidArg)?,
            );
        }
        let meter = self.meter.as_ref().expect("prepared meter").clone();
        let mut click = if let Some(mut click) = self.click.take() {
            click.set_clock(meter, rate);
            click
        } else {
            let mut click = Box::new(HostClick::new(meter, rate));
            for (strong, sound) in [false, true].into_iter().zip(&self.samples) {
                click.set_sound(strong, sound.clone());
            }
            click
        };
        click.set_output(self.destination(), self.gain);
        Ok(click)
    }

    fn device_mixer(
        &self,
        mut count: CountIn,
        rate: f64,
        frames_per_beat: f64,
    ) -> Box<ndms_realtime::CountInMixer> {
        let (gain, destination, sounds) = (self.gain, self.destination(), self.samples.clone());
        let mut voice = ClickVoice::default();
        Box::new(move |frames, mut cue| {
            for (index, frame) in frames.iter_mut().enumerate() {
                if let Some(accent) = count.accent(index, frames_per_beat) {
                    voice.trigger(accent, rate, &sounds);
                }
                let click = voice.frame(rate, gain, &sounds);
                if destination != ClickDestination::Cue {
                    mix_frame(frame, click);
                }
                if destination != ClickDestination::Main
                    && let Some(cue) = &mut cue
                {
                    mix_frame(&mut cue[index], click);
                }
            }
            count.position += frames.len() as f64 / frames_per_beat;
        })
    }

    fn render(
        &mut self,
        engine: &mut Engine,
        output: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
    ) -> Result<(f64, usize), NotaResult> {
        if output.is_empty() {
            return Ok((engine.position(), 0));
        }
        let mut leading = 0;
        let rate = engine.sample_rate();
        if let Some(mut count) = self
            .count
            .take_if(|count| count.device_frames_per_beat.is_none())
        {
            let frames_per_beat =
                240.0 * rate / (engine.bpm() * f64::from(count.marker.denominator));
            let nominal = ((count.beats - count.position) * frames_per_beat).round() as usize;
            leading = nominal.min(output.len());
            let mut click = self.take_click(engine)?;
            let mut frame = 0;
            click.count(leading, || {
                frame += 1;
                count.accent(frame - 1, frames_per_beat)
            });
            count.position += leading as f64 / frames_per_beat;
            engine.render_stopped_preview(
                &mut output[..leading],
                cue.as_deref_mut().map(|cue| &mut cue[..leading]),
                Some(&mut click),
            );
            self.click = Some(click);
            if leading == nominal {
                engine.set_playing(true);
                crate::recording::session::finish_count_in(engine)?;
                self.moved(true);
            } else {
                self.count = Some(count);
                return Ok((engine.position(), leading));
            }
        }

        let seam = leading < output.len() && engine.wrap_pending_seam();
        let start_beat = engine.position();
        let output = &mut output[leading..];
        let cue = cue.map(|cue| &mut cue[leading..]);
        let mut click = if engine.playing() {
            self.preview = None;
            let moved = self.moved.as_mut().map(|moved| {
                moved.beat.get_or_insert(start_beat);
                *moved
            });
            let enabled =
                self.metronome || engine.document().manifest()["transport"]["metronomeOn"] == true;
            if enabled && !output.is_empty() {
                let mut click = self.take_click(engine)?;
                self.moved = None;
                let meter = engine.cached_renderer().and_then(Renderer::session_meter);
                match moved {
                    Some(Moved {
                        beat: Some(beat),
                        keep_voice,
                    }) => {
                        if !keep_voice {
                            click.silence();
                        }
                        click.reset_pulse(beat, meter);
                    }
                    _ if seam => click.reset_pulse(start_beat, None),
                    _ => {}
                }
                Some(click)
            } else {
                None
            }
        } else if self.preview.is_some() {
            self.preview(engine, output.len())?
        } else {
            None
        };
        let rendered = if output.is_empty() {
            Ok(())
        } else {
            engine.render_arrangement(output, cue, self.loop_record_replace, click.as_deref_mut())
        };
        if click.is_some() {
            self.click = click;
        }
        rendered?;
        Ok((start_beat, leading))
    }

    /// The click for the next frames of the meter that the editor plays while stopped.
    fn preview(
        &mut self,
        engine: &Engine,
        frames: usize,
    ) -> Result<Option<Box<HostClick>>, NotaResult> {
        let mut click = self.take_click(engine)?;
        let mut preview = self.preview.take().expect("active click preview");
        let marker = self
            .meter
            .as_ref()
            .expect("prepared meter")
            .at_bar(preview.bar)
            .marker;
        if marker.bar != preview.bar {
            self.click = Some(click);
            return Ok(None);
        }
        let increase = engine.bpm() / (60.0 * engine.sample_rate() * marker.beats_per_bar());
        click.count(frames, || preview.accent(marker, increase));
        self.preview = Some(preview);
        Ok(Some(click))
    }
}

fn mix_frame(target: &mut [f32; 2], click: [f32; 2]) {
    for (target, sample) in target.iter_mut().zip(click) {
        *target = (*target + sample).clamp(-1.0, 1.0);
    }
}

pub(crate) fn publish(engine: &Engine, start: f64, leading: usize, frames: usize) {
    if let Some(snapshot) = &engine.transport_runtime.snapshot {
        snapshot.publish(engine, start, leading, frames);
    }
}

pub(crate) fn render(
    engine: &mut Engine,
    main: &mut [[f32; 2]],
    cue: Option<&mut [[f32; 2]]>,
) -> Result<(f64, usize), NotaResult> {
    let mut runtime = std::mem::take(&mut engine.transport_runtime);
    let result = runtime.render(engine, main, cue);
    engine.transport_runtime = runtime;
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_count_in(handle: *mut NotaEngine, bars: i32) -> NotaResult {
    if bars < 0 {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        engine.transport_runtime.count_bars = bars.min(8);
        Ok(())
    })
}

pub(crate) fn count_in_frames(engine: &Engine) -> usize {
    engine.transport_runtime.count.as_ref().map_or(0, |count| {
        if count.device_frames_per_beat.is_some() {
            return engine.runtime.count_in_remaining().unwrap_or_default() as usize;
        }
        let frames_per_beat =
            240.0 * engine.sample_rate() / (engine.bpm() * f64::from(count.marker.denominator));
        ((count.beats - count.position).max(0.0) * frames_per_beat).round() as usize
    })
}

fn remaining_beats(engine: &Engine, count: &CountIn) -> f64 {
    if let Some(frames_per_beat) = count.device_frames_per_beat {
        return engine.runtime.count_in_remaining().unwrap_or_default() as f64 / frames_per_beat;
    }
    (count.beats - count.position).max(0.0)
}

pub(crate) fn record_position(engine: &Engine) -> f64 {
    let remaining = engine
        .transport_runtime
        .count
        .as_ref()
        .map_or(0.0, |count| {
            remaining_beats(engine, count) * 4.0 / f64::from(count.marker.denominator)
        });
    engine.position() - remaining
}

pub(crate) fn start_count_in(engine: &mut Engine) -> Result<bool, NotaResult> {
    if engine.transport_runtime.count.is_some() {
        return Ok(true);
    }
    let count_bars = engine.transport_runtime.count_bars;
    if count_bars == 0 || engine.playing() {
        return Ok(false);
    }
    let meter = MeterMap::from_manifest(engine.document().manifest())
        .map_err(|_| NotaResult::InvalidArg)?;
    let marker = meter.at_beat(engine.position()).marker;
    let rate = engine.sample_rate();
    let device_frames_per_beat = engine
        .runtime
        .has_output()
        .then(|| 240.0 * rate / (engine.bpm() * f64::from(marker.denominator)));
    let count = CountIn {
        device_frames_per_beat,
        marker,
        position: 0.0,
        beats: f64::from(count_bars) * f64::from(marker.numerator),
        last_pulse: None,
    };
    if let Some(period) = device_frames_per_beat {
        let mixer = engine.transport_runtime.device_mixer(count, rate, period);
        engine
            .runtime
            .start_count_in((count.beats * period).round() as u64, mixer)?;
    }
    engine.transport_runtime.playing_changed();
    engine.transport_runtime.count = Some(count);
    Ok(true)
}

fn counting_on_device(engine: &Engine) -> bool {
    engine
        .transport_runtime
        .count
        .is_some_and(|count| count.device_frames_per_beat.is_some())
}

pub(crate) fn sync_device_count_in(engine: &mut Engine) -> Result<(), NotaResult> {
    if counting_on_device(engine) && engine.runtime.count_in_remaining() == Some(0) {
        engine.set_playing(true);
        crate::recording::session::finish_count_in(engine)?;
    }
    Ok(())
}

pub(crate) fn cancel_device_count_in(engine: &mut Engine) {
    if counting_on_device(engine) {
        engine.set_playing(false);
    }
}

pub(crate) fn cancel_count_in(engine: &mut Engine) -> bool {
    if engine.transport_runtime.count.is_none() {
        return false;
    }
    cancel_device_count_in(engine);
    engine.transport_runtime.playing_changed();
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_play_count_in(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| {
        if !start_count_in(engine)? {
            engine.set_playing(true);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_count_in_beats(handle: *const NotaEngine) -> f64 {
    access(handle, 0.0, 0.0, |engine| {
        engine
            .transport_runtime
            .count
            .as_ref()
            .map_or(0.0, |count| remaining_beats(engine, count))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_metronome(
    handle: *mut NotaEngine,
    enabled: i32,
) -> NotaResult {
    change(handle, |engine| {
        engine.transport_runtime.metronome = enabled != 0;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_click_destination(
    handle: *mut NotaEngine,
    dest: i32,
) -> NotaResult {
    if !(0..=2).contains(&dest) {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        engine.transport_runtime.destination = dest;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_click_destination(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| engine.transport_runtime.destination)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_click_volume(
    handle: *mut NotaEngine,
    gain: f32,
) -> NotaResult {
    if !gain.is_finite() {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        engine.transport_runtime.gain = gain.clamp(0.0, 2.0);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_click_preview(
    handle: *mut NotaEngine,
    bar: i32,
) -> NotaResult {
    if bar < -1 {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        let runtime = &mut engine.transport_runtime;
        if let Ok(bar) = u32::try_from(bar) {
            if runtime
                .preview
                .as_ref()
                .is_none_or(|preview| preview.bar != bar)
            {
                runtime.preview = Some(Preview {
                    bar,
                    phase: 0.0,
                    last_pulse: None,
                });
            }
        } else {
            runtime.preview = None;
            if let Some(click) = &mut runtime.click {
                click.silence();
            }
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_click_preview_step(handle: *const NotaEngine) -> i32 {
    access(handle, -1, -1, |engine| {
        engine
            .transport_runtime
            .preview
            .as_ref()
            .and_then(|preview| preview.last_pulse)
            .map_or(-1, |step| step as i32)
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// If non-null, path must point to a readable NUL-terminated UTF-8 string.
pub unsafe extern "C" fn nota_click_sound_prepare(path: *const c_char) -> *mut NotaClickSound {
    guarded(ptr::null_mut(), || {
        if path.is_null() {
            return ptr::null_mut();
        }
        let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return ptr::null_mut();
        };
        let Ok(mut preview) = ndms_import::Preview::open_import(Path::new(path)) else {
            return ptr::null_mut();
        };
        let metadata = preview.metadata();
        let max_frames = 2 * usize::try_from(metadata.sample_rate).unwrap_or_default();
        if !matches!(metadata.sample_rate, 1..=384_000)
            || !matches!(metadata.source_channels, 1..=8)
            || metadata
                .frames
                .is_some_and(|frames| frames > max_frames as u64)
        {
            return ptr::null_mut();
        }
        let Ok(frames) = preview.read_frames(0, max_frames + 1) else {
            return ptr::null_mut();
        };
        if frames.is_empty() || frames.len() > max_frames {
            return ptr::null_mut();
        }
        let Ok(id) =
            NEXT_SOUND.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        else {
            return ptr::null_mut();
        };
        let Ok(mut sounds) = SOUNDS.lock() else {
            return ptr::null_mut();
        };
        sounds.insert(
            id,
            Arc::new(Audio {
                frames,
                sample_rate: metadata.sample_rate,
            }),
        );
        ptr::without_provenance_mut(id)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_click_sound_destroy(sound: *mut NotaClickSound) {
    guarded((), || {
        if let Ok(mut sounds) = SOUNDS.lock() {
            sounds.remove(&sound.addr());
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_click_sound(
    handle: *mut NotaEngine,
    strong: i32,
    sound: *const NotaClickSound,
) -> NotaResult {
    if !matches!(strong, 0 | 1) {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        let sample = if sound.is_null() {
            None
        } else {
            let sounds = SOUNDS.lock().map_err(|_| NotaResult::Unknown)?;
            Some(
                sounds
                    .get(&sound.addr())
                    .cloned()
                    .ok_or(NotaResult::InvalidArg)?,
            )
        };
        let runtime = &mut engine.transport_runtime;
        if let Some(click) = &mut runtime.click {
            click.set_sound(strong == 1, sample.clone());
        }
        runtime.samples[strong as usize] = sample;
        Ok(())
    })
}

#[test]
fn fractional_seek_to_pulse_plays_the_same_click_as_an_aligned_pulse() {
    let rate = 48_000.5;
    let render = |beat| {
        let mut engine = Engine::new();
        engine.set_bpm(120.).unwrap();
        engine.transport_runtime.metronome = true;
        engine.seek(beat).unwrap();
        engine.set_playing(true);
        let mut out = [[0.; 2]; 128];
        engine.render(&mut out, None, Some(rate)).unwrap();
        out
    };
    let aligned = render(4.0);
    assert!(aligned.iter().any(|sample| sample[0].abs() > 0.01));
    // Beats 1 and 5 are both regular pulses, one quarter of a sample off the grid.
    let regular = render(1.0);
    assert!(regular.iter().any(|sample| sample[0].abs() > 0.01));
    assert_eq!(render(5.0), regular);
}

// Nota ea4778c2 adds the click to the mix before the loop fade and the Main devices
// (RenderBlockLoop.cpp 645-661). PCM of the pinned engine, left channel.
#[cfg(test)]
mod order {
    use super::*;
    use crate::{
        devices::{nota_device_set_param, nota_track_add_builtin_device},
        nota_engine_create, nota_engine_destroy, nota_engine_render_offline_at,
        nota_transport_play,
        state::MASTER_TRACK_ID as MAIN,
        transport::nota_transport_set_loop,
    };

    fn render(frames: usize, block: usize, setup: impl Fn(*mut NotaEngine)) -> Vec<[f32; 2]> {
        let engine = nota_engine_create();
        assert_eq!(nota_transport_set_metronome(engine, 1), NotaResult::Ok);
        setup(engine);
        assert_eq!(nota_transport_play(engine), NotaResult::Ok);
        let mut out = vec![[0.0_f32; 2]; frames];
        for block in out.chunks_mut(block) {
            let frames = block.len() as i32;
            let result = unsafe {
                nota_engine_render_offline_at(engine, block.as_mut_ptr().cast(), frames, 48_000.0)
            };
            assert_eq!(result, NotaResult::Ok);
        }
        nota_engine_destroy(engine);
        out
    }

    fn assert_native(pcm: &[[f32; 2]], expected: &[(usize, f32)]) {
        for &(frame, value) in expected {
            let actual = pcm[frame][0];
            assert!(
                (actual - value).abs() <= 1e-6,
                "{frame}: {actual} vs {value}"
            );
        }
    }

    #[test]
    fn the_click_fades_with_the_loop_seam() {
        for block in [64, 512, 4096] {
            let pcm = render(13_000, block, |engine| {
                assert_eq!(
                    nota_transport_set_loop(engine, 1, 0.0, 0.26),
                    NotaResult::Ok
                );
            });
            assert_native(
                &pcm,
                &[
                    (1, 0.097_477_42),
                    (72, 0.475),
                    (1400, -0.013888889),
                    (6239, 0.0),
                    (6241, 0.000_180_422_18),
                    (6250, 0.025_223_928),
                    (6300, -0.316_729),
                    (6312, 0.475),
                    (12481, 0.000_180_422_18),
                    (12500, -0.066_473_75),
                ],
            );
        }
    }

    /// Nota gives a device the caller's whole block at once (RenderBlockLoop.cpp 676-700), so
    /// Level and Compressor wake for all of it.
    #[test]
    fn a_long_block_is_one_call_for_the_main_devices() {
        for (kind, block, expected) in [
            (18, 512, [(24_962, 0.065_418_57), (48_973, 0.538_437_8)]),
            (18, 4_096, [(24_962, 0.066_607_326), (48_973, 0.556_877_9)]),
            (1, 512, [(24_500, 0.129_951_6), (48_276, -0.374_877_15)]),
            (1, 4_096, [(24_500, 0.130_994_81), (48_276, -0.378_173_95)]),
        ] {
            let pcm = render(49_152, block, |engine| {
                assert_eq!(nota_track_add_builtin_device(engine, MAIN, kind), 0);
            });
            assert_native(&pcm, &expected);
        }
    }

    #[test]
    fn the_click_runs_through_the_main_devices() {
        let pcm = render(13_000, 512, |engine| {
            assert_eq!(nota_track_add_builtin_device(engine, MAIN, 6), 0);
            assert_eq!(
                nota_device_set_param(engine, MAIN, 0, 0, 0.4),
                NotaResult::Ok
            );
        });
        assert_native(
            &pcm,
            &[
                (1, 0.018_640_315),
                (5, 0.455_604_64),
                (20, -0.469_503_97),
                (100, 0.370_407_9),
                (500, -0.275_728_46),
                (1000, 0.230_362_9),
                (2000, 2.646_715_6e-5),
            ],
        );
    }
}
