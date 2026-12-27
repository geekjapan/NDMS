// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Click synthesis, count-in and preview behavior follow Nota ea4778c2.

use std::{
    collections::HashMap,
    f64::consts::TAU,
    ffi::{CStr, c_char},
    path::Path,
    ptr,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use ndms_media::Audio;
use ndms_transport::{ClickAccent, MeterMap, MeterMarker};

use crate::{NotaEngine, NotaResult, access, change, guarded, state::Engine};

use super::{mapping::MappingState, presentation::Publisher};

const CLICK_LENGTH_SECONDS: f64 = 0.03;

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
    samples: [Option<Arc<Audio>>; 2],
    count_bars: i32,
    count: Option<CountIn>,
    preview: Option<Preview>,
    meter: Option<MeterMap>,
    last_pulse: Option<(u32, u64)>,
    voice: Voice,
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

#[derive(Default)]
enum Voice {
    #[default]
    Silent,
    BuiltIn {
        frequency: f64,
        phase: f64,
        remaining: u32,
    },
    Sample {
        strong: bool,
        position: f64,
    },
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
            meter: None,
            last_pulse: None,
            voice: Voice::Silent,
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
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.invalidate();
        }
        self.last_pulse = None;
        self.voice = Voice::Silent;
    }

    pub(crate) fn meter_changed(&mut self) {
        self.meter = None;
        self.discontinuity();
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

    fn trigger(&mut self, accent: ClickAccent, rate: f64) {
        self.voice = match accent {
            ClickAccent::Muted => Voice::Silent,
            ClickAccent::Normal if self.samples[0].is_some() => Voice::Sample {
                strong: false,
                position: 0.0,
            },
            ClickAccent::Strong if self.samples[1].is_some() => Voice::Sample {
                strong: true,
                position: 0.0,
            },
            ClickAccent::Normal | ClickAccent::Strong => Voice::BuiltIn {
                frequency: if accent == ClickAccent::Strong {
                    1500.0
                } else {
                    1000.0
                },
                phase: 0.0,
                remaining: click_frames(rate),
            },
        };
    }

    fn mix(&mut self, rate: f64, main: &mut [f32; 2], cue: Option<&mut [f32; 2]>) {
        let value = match &mut self.voice {
            Voice::Silent => return,
            Voice::BuiltIn {
                frequency,
                phase,
                remaining,
            } => {
                if *remaining == 0 {
                    self.voice = Voice::Silent;
                    return;
                }
                let envelope = *remaining as f32 / click_frames(rate) as f32;
                let sample = phase.sin() as f32 * envelope * 0.5 * self.gain;
                *phase += TAU * *frequency / rate;
                if *phase >= TAU {
                    *phase -= TAU;
                }
                *remaining -= 1;
                [sample; 2]
            }
            Voice::Sample { strong, position } => {
                let Some(sample) = &self.samples[usize::from(*strong)] else {
                    return;
                };
                let index = *position as usize;
                let Some(&current) = sample.frames.get(index) else {
                    return;
                };
                let next = sample.frames.get(index + 1).copied().unwrap_or_default();
                let fraction = (*position - index as f64) as f32;
                *position += f64::from(sample.sample_rate) / rate;
                std::array::from_fn(|channel| {
                    (current[channel] + (next[channel] - current[channel]) * fraction) * self.gain
                })
            }
        };
        if self.destination != 1 {
            mix_frame(main, value);
        }
        if self.destination != 0
            && let Some(cue) = cue
        {
            mix_frame(cue, value);
        }
    }

    fn refresh_meter(&mut self, engine: &Engine) -> Result<(), NotaResult> {
        if self.meter.is_none() {
            self.meter = Some(
                MeterMap::from_manifest(engine.document().manifest())
                    .map_err(|_| NotaResult::InvalidArg)?,
            );
        }
        Ok(())
    }

    fn mix_count_in(
        &mut self,
        count: &mut CountIn,
        frames_per_beat: f64,
        rate: f64,
        prefix: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
    ) {
        for (index, frame) in prefix.iter_mut().enumerate() {
            let position = count.position + index as f64 / frames_per_beat;
            let pulse = position * f64::from(count.marker.pulses_per_bar())
                / f64::from(count.marker.numerator);
            let pulse = (pulse + 1e-9).floor() as u64;
            if count.last_pulse != Some(pulse) {
                self.trigger(count.marker.click_accent(pulse), rate);
                count.last_pulse = Some(pulse);
            }
            self.mix(rate, frame, cue.as_deref_mut().map(|cue| &mut cue[index]));
        }
        count.position += prefix.len() as f64 / frames_per_beat;
    }

    fn device_mixer(
        &self,
        mut count: CountIn,
        rate: f64,
        frames_per_beat: f64,
    ) -> Box<ndms_realtime::CountInMixer> {
        let mut voice = Self {
            gain: self.gain,
            destination: self.destination,
            samples: self.samples.clone(),
            ..Self::default()
        };
        Box::new(move |frames, cue| {
            voice.mix_count_in(&mut count, frames_per_beat, rate, frames, cue)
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
            let prefix = &mut output[..leading];
            engine
                .render_stopped_preview(prefix, cue.as_deref_mut().map(|cue| &mut cue[..leading]));
            self.mix_count_in(
                &mut count,
                frames_per_beat,
                rate,
                prefix,
                cue.as_deref_mut(),
            );
            if leading == nominal {
                engine.set_playing(true);
                crate::recording::session::finish_count_in(engine)?;
                self.last_pulse = None;
            } else {
                self.count = Some(count);
                return Ok((engine.position(), leading));
            }
        }

        if leading < output.len() {
            engine.wrap_pending_seam();
        }
        let start_beat = engine.position();
        let song_start = engine.song_sample();
        let output = &mut output[leading..];
        let mut cue = cue.map(|cue| &mut cue[leading..]);
        let inline_click = self.metronome
            && engine.document().manifest()["transport"]["metronomeOn"].as_bool() != Some(true);
        let observe_session = inline_click
            && engine.playing()
            && engine
                .cached_renderer()
                .is_some_and(ndms_engine::Renderer::has_session_clock);
        if observe_session {
            engine
                .session_renderer()?
                .observe_session_clock(output.len())
                .map_err(|_| NotaResult::Unknown)?;
        }
        if !output.is_empty() {
            engine.render_arrangement(output, cue.as_deref_mut(), self.loop_record_replace)?;
        }
        if engine.playing() {
            self.preview = None;
            if inline_click {
                self.refresh_meter(engine)?;
                self.mix_playing(engine, song_start, output, cue);
            }
        } else if self.preview.is_some() {
            self.refresh_meter(engine)?;
            self.mix_preview(engine, output, cue);
        }
        Ok((start_beat, leading))
    }

    fn mix_playing(
        &mut self,
        engine: &Engine,
        mut song_sample: f64,
        output: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
    ) {
        let rate = engine.sample_rate();
        let loop_range = loop_samples(engine).filter(|range| song_sample < range.end);
        let renderer = engine.cached_renderer();
        let meter_lane = engine.document().manifest()["transport"]["meterMarkers"]
            .as_array()
            .is_some_and(|markers| !markers.is_empty());
        for (index, frame) in output.iter_mut().enumerate() {
            if let Some(range) = &loop_range
                && song_sample >= range.end - 0.5
            {
                song_sample = range.start;
                self.last_pulse = None;
            }
            let clock = renderer
                .and_then(|renderer| renderer.observed_session_clock(song_sample.round() as u64));
            let beat = clock.map_or_else(
                || engine.beat_at_seconds(song_sample / rate),
                |clock| clock.beat,
            );
            let scene_meter = clock.map_or_else(
                || renderer.and_then(ndms_engine::Renderer::session_meter),
                |clock| clock.meter,
            );
            let (marker, start) = if let Some(meter) = scene_meter.filter(|_| !meter_lane) {
                (
                    MeterMarker::new(0, meter.numerator.into(), meter.denominator.into()),
                    0.0,
                )
            } else {
                let region = self
                    .meter
                    .as_ref()
                    .expect("prepared meter")
                    .at_beat(beat + 1e-10);
                (region.marker, region.start_beat)
            };
            let pulse = (beat - start).max(0.0) * f64::from(marker.pulses_per_bar())
                / marker.beats_per_bar();
            let previous = self.last_pulse.is_some();
            let local = (pulse + 1e-10).floor() as u64;
            let id = (marker.bar, local);
            if self.last_pulse != Some(id) && (previous || pulse - pulse.floor() < 1e-8) {
                self.trigger(marker.click_accent(local), rate);
            }
            self.last_pulse = Some(id);
            self.mix(rate, frame, cue.as_deref_mut().map(|cue| &mut cue[index]));
            song_sample += 1.;
        }
    }

    fn mix_preview(
        &mut self,
        engine: &Engine,
        output: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
    ) {
        let Some(mut preview) = self.preview.take() else {
            return;
        };
        let region = self
            .meter
            .as_ref()
            .expect("prepared meter")
            .at_bar(preview.bar);
        if region.marker.bar != preview.bar {
            return;
        }
        let rate = engine.sample_rate();
        let increase = engine.bpm() / (60.0 * rate * region.marker.beats_per_bar());
        for (index, frame) in output.iter_mut().enumerate() {
            let pulse =
                (preview.phase * f64::from(region.marker.pulses_per_bar()) + 1e-9).floor() as u64;
            if preview.last_pulse != Some(pulse) {
                self.trigger(region.marker.click_accent(pulse), rate);
                preview.last_pulse = Some(pulse);
            }
            self.mix(rate, frame, cue.as_deref_mut().map(|cue| &mut cue[index]));
            preview.phase += increase;
            if preview.phase >= 1.0 - 1e-10 {
                preview.phase = (preview.phase - 1.0).max(0.0);
                preview.last_pulse = None;
            }
        }
        self.preview = Some(preview);
    }
}

fn click_frames(rate: f64) -> u32 {
    (CLICK_LENGTH_SECONDS * rate) as u32
}

fn mix_frame(target: &mut [f32; 2], click: [f32; 2]) {
    for (target, sample) in target.iter_mut().zip(click) {
        *target = (*target + sample).clamp(-1.0, 1.0);
    }
}

fn loop_samples(engine: &Engine) -> Option<std::ops::Range<f64>> {
    let transport = &engine.document().manifest()["transport"];
    if transport["loopOn"].as_bool() != Some(true) {
        return None;
    }
    let rate = engine.sample_rate();
    let start = engine.seconds_at_beat(transport["loopStart"].as_f64()?) * rate;
    let end = engine.seconds_at_beat(transport["loopEnd"].as_f64()?) * rate;
    (start < end).then_some(start..end)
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
            runtime.voice = Voice::Silent;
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
        let Ok(mut preview) = ndms_import::Preview::open(Path::new(path)) else {
            return ptr::null_mut();
        };
        let metadata = preview.metadata();
        let max_frames = 2 * usize::try_from(metadata.sample_rate).unwrap_or_default();
        if !matches!(metadata.sample_rate, 1..=384_000)
            || !matches!(metadata.channels, 1..=8)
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
        if matches!(runtime.voice, Voice::Sample { strong: active, .. } if active == (strong == 1))
        {
            runtime.voice = Voice::Silent;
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
