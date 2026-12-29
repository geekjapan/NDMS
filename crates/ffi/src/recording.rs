// SPDX-License-Identifier: AGPL-3.0-only
// Recording ABI and behaviors adapted from Nota's EngineRecording and EngineRecordingAudio.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod capture;
mod clock;
mod commit;
pub(crate) mod controller;
mod expression;
pub(crate) mod monitor;
mod performance;
pub(crate) mod retry;
pub(crate) mod routed;
mod self_test;
pub(crate) mod session;

use std::{collections::VecDeque, slice};

use ndms_engine::{NodeId, SessionTransition};
use ndms_midi::ExpressionDimension;
use ndms_transport::TempoMap;
use serde_json::Value;

use crate::{NotaEngine, NotaResult, access, change, state::Engine, track_io};

use capture::{Capture, Device};

const MAX_INPUT_FRAMES: usize = 1_048_576;
const MAX_TAKE_FRAMES: usize = 8_388_608;
const MAX_CAPTURED_TOTAL_FRAMES: usize = 16_777_216;
const MAX_PREVIEW_BUCKETS: usize = 1_048_576;
const MAX_LANES: usize = 16;

#[derive(Default)]
pub(crate) struct RecordingState {
    presses: Vec<Press>,
    routed_presses: Vec<routed::Press>,
    take: Option<Take>,
    skipped: Vec<(i32, i32)>,
    start_status: i32,
    last_audio_start: f64,
    landed_slots: Vec<(i32, i32)>,
    landing_wait: Option<session::LandingWait>,
    pub(crate) monitor: monitor::Monitor,
    pub(crate) applying_midi_preview: bool,
}

impl RecordingState {
    pub(crate) fn active(&self) -> bool {
        self.take.is_some()
    }
}

struct Block {
    channels: usize,
    samples: Vec<f32>,
}

struct AudioLane {
    track: i32,
    first: usize,
    width: usize,
    captured: Vec<[f32; 2]>,
    active: bool,
    bus: Option<NodeId>,
}

#[derive(Clone, Copy)]
struct LoopWindow {
    beat: f64,
    frames: usize,
    origin: usize,
}

struct MidiLane {
    track: i32,
    capturing: bool,
    held: Vec<HeldNote>,
    taps: Vec<TimedNote>,
    notes: Vec<TimedNote>,
    controllers: Vec<controller::Captured>,
}

struct Press {
    track: i32,
    note: NotaRecordHeldNote,
    rolling_beat: Option<f64>,
    awaiting_attack: bool,
}

struct HeldNote {
    on: NotaRecordHeldNote,
    token: Option<u64>,
    down: bool,
    expression: expression::Captured,
}

struct TimedNote {
    on: NotaRecordHeldNote,
    end: f64,
    pass: usize,
    expression: expression::Recorded,
}

struct Take {
    start: f64,
    audio_start: f64,
    return_to: f64,
    started_transport: bool,
    counted_in: bool,
    attempt: Option<retry::Attempt>,
    rate: u32,
    tempo: TempoMap,
    session_clock: clock::RecordedClock,
    loop_window: Option<LoopWindow>,
    audio: Vec<AudioLane>,
    midi: Vec<MidiLane>,
    spans: Vec<performance::Span>,
    blocks: VecDeque<Block>,
    pending_frames: usize,
    capture: Option<Capture>,
    bus_capture: Option<ndms_realtime::BusCapture>,
    latency_frames: u32,
    slots: Vec<session::SlotTake>,
    published_midi: Vec<commit::PublishedMidi>,
    midi_dirty: bool,
    pass: usize,
    pass_replace: bool,
    replace_triggered: bool,
}

impl Take {
    fn beat_after_frames(&self, origin: f64, frames: usize) -> f64 {
        let seconds = self.tempo.seconds_at(origin) + frames as f64 / f64::from(self.rate);
        self.tempo.beat_at_seconds(seconds)
    }

    fn replace_earlier_passes(&mut self) {
        if self.slots.is_empty() && self.pass_replace && self.pass > 0 && !self.replace_triggered {
            for lane in &mut self.midi {
                lane.notes.retain(|note| note.pass >= self.pass);
                lane.controllers.retain(|point| point.pass >= self.pass);
            }
            self.replace_triggered = true;
            self.midi_dirty = true;
        }
    }

    fn preview_origin(&self) -> f64 {
        self.loop_window
            .map_or(self.audio_start, |window| window.beat)
    }

    fn preview_len(&self, lane: &AudioLane) -> usize {
        self.loop_window
            .map_or(lane.captured.len(), |window| window.frames)
    }

    fn preview_frame(&self, lane: &AudioLane, index: usize) -> [f32; 2] {
        let Some(window) = self.loop_window else {
            return lane.captured[index];
        };
        let first = (index + window.frames - window.origin) % window.frames;
        if first >= lane.captured.len() {
            return [0.0; 2];
        }
        let recent = first + ((lane.captured.len() - first - 1) / window.frames) * window.frames;
        lane.captured[recent]
    }

    fn lane(&self, track: i32) -> Option<&AudioLane> {
        self.audio
            .iter()
            .find(|lane| lane.active && (track == 0 || lane.track == track))
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotaPassSpan {
    track_id: i32,
    slot: i32,
    start_beat: f64,
    end_beat: f64,
    slot_pos: f64,
    open: i32,
    warped: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotaRecordHeldNote {
    pitch: i32,
    source: i32,
    start_beat: f64,
    velocity: f32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(align_of::<NotaPassSpan>() == align_of::<f64>());
    assert!(offset_of!(NotaPassSpan, track_id) == 0);
    assert!(offset_of!(NotaPassSpan, slot) == 4);
    assert!(offset_of!(NotaPassSpan, start_beat) == 8);
    assert!(offset_of!(NotaPassSpan, end_beat) == 16);
    assert!(offset_of!(NotaPassSpan, slot_pos) == 24);
    assert!(offset_of!(NotaPassSpan, open) == 32);
    assert!(offset_of!(NotaPassSpan, warped) == 36);
    assert!(size_of::<NotaPassSpan>() == 40);
    assert!(align_of::<NotaRecordHeldNote>() == align_of::<f64>());
    assert!(offset_of!(NotaRecordHeldNote, pitch) == 0);
    assert!(offset_of!(NotaRecordHeldNote, source) == 4);
    assert!(offset_of!(NotaRecordHeldNote, start_beat) == 8);
    assert!(offset_of!(NotaRecordHeldNote, velocity) == 16);
    if align_of::<f64>() == 8 {
        assert!(size_of::<NotaRecordHeldNote>() == 24);
    }
};

fn capture_window(
    transport: &Value,
    tempo: &TempoMap,
    rate: u32,
    start: f64,
) -> Result<Option<LoopWindow>, NotaResult> {
    Ok(if transport["loopOn"] == true {
        let begin = transport["loopStart"].as_f64().unwrap_or(0.0);
        let end = transport["loopEnd"].as_f64().unwrap_or(4.0);
        if end > begin && start < end {
            let frames = ((tempo.seconds_at(end) - tempo.seconds_at(begin)) * f64::from(rate))
                .round() as usize;
            if frames > MAX_TAKE_FRAMES {
                return Err(NotaResult::InvalidArg);
            }
            let local = begin + (start - begin).rem_euclid(end - begin);
            let offset = ((tempo.seconds_at(local) - tempo.seconds_at(begin)) * f64::from(rate))
                .round() as usize;
            (frames > 0).then(|| LoopWindow {
                beat: begin,
                frames,
                origin: offset % frames,
            })
        } else {
            None
        }
    } else {
        None
    })
}

// Drain before the seek so the first sample on the other side lands at its actual beat.
pub(crate) fn seek_audio(engine: &mut Engine, beat: f64) -> Result<(), NotaResult> {
    let Some(take) = engine
        .recording
        .take
        .as_ref()
        .filter(|t| t.slots.is_empty() && !t.audio.is_empty())
    else {
        return Ok(());
    };
    let transport = &engine.document().manifest()["transport"];
    let start = take.tempo.beat_at_seconds(engine.seconds_at_beat(beat));
    let window = capture_window(transport, &take.tempo, take.rate, start)?;
    if window.is_some() == take.loop_window.is_some() {
        return Ok(());
    }
    pump_capture(engine, false)?;
    drain_queued(engine)?;
    let mut take = engine.recording.take.take().expect("queued take");
    let placed = commit::place(engine, &take, false, None);
    if placed.is_ok() {
        for lane in &mut take.audio {
            lane.captured.clear();
        }
        take.audio_start = start;
        take.loop_window = window;
        engine.recording.last_audio_start = beat;
    }
    engine.recording.take = Some(take);
    placed
}

fn setup_take(engine: &Engine, start: f64) -> Result<Take, NotaResult> {
    if !start.is_finite() || start < 0.0 {
        return Err(NotaResult::InvalidArg);
    }
    let rate = crate::sample_rate(engine.sample_rate())?;
    let manifest = engine.document().manifest();
    // The capture runs on the tempo that plays, which a hand-held tempo takes from the lane.
    let tempo = engine.tempo().clone();
    let loop_window = capture_window(&manifest["transport"], &tempo, rate, start)?;
    Ok(Take {
        start,
        audio_start: start,
        return_to: start,
        started_transport: !engine.playing(),
        counted_in: false,
        attempt: None,
        rate,
        session_clock: clock::RecordedClock::new(tempo.clock_bpm(start)),
        tempo,
        loop_window,
        audio: Vec::new(),
        midi: Vec::new(),
        spans: Vec::new(),
        blocks: VecDeque::new(),
        pending_frames: 0,
        capture: None,
        bus_capture: None,
        latency_frames: 0,
        slots: Vec::new(),
        published_midi: Vec::new(),
        midi_dirty: false,
        pass: 0,
        pass_replace: engine.transport_runtime.loop_record_replace(),
        replace_triggered: false,
    })
}

fn lane(track: i32, first: usize, width: usize) -> AudioLane {
    AudioLane {
        track,
        first,
        width,
        captured: Vec::new(),
        active: true,
        bus: None,
    }
}

fn select_lanes(
    engine: &Engine,
    take: &mut Take,
    channels: usize,
    skipped: &mut Vec<(i32, i32)>,
    include_midi: bool,
    physical: bool,
) -> bool {
    let mut armed_audio = false;
    let mut internal = false;
    let manifest = engine.document().manifest();
    let Some(tracks) = manifest["tracks"].as_array() else {
        return false;
    };
    for (index, metadata) in tracks.iter().enumerate() {
        let Some(track) = engine.track_id(index) else {
            continue;
        };
        if metadata["armed"] != true {
            continue;
        }
        if metadata["type"] == 1 && include_midi {
            if take.midi.len() == MAX_LANES {
                skipped.push((track, 2));
            } else {
                take.midi.push(MidiLane {
                    track,
                    capturing: true,
                    held: Vec::new(),
                    taps: Vec::new(),
                    notes: Vec::new(),
                    controllers: Vec::new(),
                });
            }
            continue;
        }
        if metadata["type"].as_i64().unwrap_or(0) != 0 {
            continue;
        }
        armed_audio = true;
        if take.audio.len() == MAX_LANES {
            skipped.push((track, 2));
            continue;
        }
        let source = metadata["recordInput"].as_i64().unwrap_or(0);
        if source != 0 {
            if !internal
                && include_midi
                && let Some(bus) = record_bus(engine, track, source)
            {
                let mut lane = lane(track, 0, 2);
                lane.bus = Some(bus);
                take.audio.push(lane);
                internal = true;
            } else {
                skipped.push((track, 4));
            }
            continue;
        }
        if channels == 0 {
            continue;
        }
        let Some((first, width)) = track_io::input_pick(engine, track) else {
            skipped.push((track, 1));
            continue;
        };
        if !matches!(width, 1 | 2)
            || first.checked_add(width).is_none_or(|end| end > channels)
            || physical
                && (first..first + width).any(|ch| !engine.audio.record_channel_available(ch))
        {
            skipped.push((track, 1));
        } else if (first..first + width).any(|channel| track_io::input_disabled(engine, channel)) {
            skipped.push((track, 3));
        } else {
            take.audio.push(lane(track, first, width));
        }
    }
    armed_audio
}

fn start_take(engine: &mut Engine) -> Result<(), NotaResult> {
    let id = engine.audio.record_input_id().map(str::to_owned);
    let latency_frames = engine.audio.record_latency_frames();
    start_take_using(engine, id.as_deref(), latency_frames, |id| {
        ndms_io::InputDevice::select(id).map_err(|_| NotaResult::AudioDevice)
    })
}

fn start_take_using<D: Device>(
    engine: &mut Engine,
    input_id: Option<&str>,
    latency_frames: u32,
    select: impl FnOnce(&str) -> Result<D, NotaResult>,
) -> Result<(), NotaResult> {
    if engine.recording.take.is_some() {
        return Ok(());
    }
    if engine.automation_write.tempo_written() {
        return Err(NotaResult::AlreadyRunning);
    }
    let start = engine.position();
    let channels = track_io::test_input_channels(engine);
    let mut take = setup_take(engine, start)?;
    let mut skipped = Vec::new();
    let physical_id = input_id.filter(|_| channels == 0);
    let candidates = if physical_id.is_some() {
        usize::MAX
    } else {
        channels
    };
    let armed_audio = select_lanes(
        engine,
        &mut take,
        candidates,
        &mut skipped,
        true,
        physical_id.is_some(),
    );
    if let Some(id) = physical_id
        && take.audio.iter().any(|lane| lane.bus.is_none())
    {
        engine.recording.start_status = 2;
        engine.recording.skipped.clear();
        let device = select(id)?;
        let (rate, available) = device.format();
        if rate != take.rate || available == 0 {
            return Err(NotaResult::AudioDevice);
        }
        if take
            .audio
            .iter()
            .any(|lane| lane.bus.is_none() && lane.first + lane.width > available)
        {
            take.audio.clear();
            take.midi.clear();
            skipped.clear();
            select_lanes(engine, &mut take, available, &mut skipped, true, true);
        }
        if take.audio.iter().any(|lane| lane.bus.is_none()) {
            take.capture = Some(Capture::new(device.open()?, available));
            take.latency_frames = latency_frames;
        }
    }
    let session_playing = engine.cached_renderer().is_some_and(|renderer| {
        renderer.active_scene().is_some()
            || renderer.pending_scene().is_some()
            || (0..renderer.session_track_count()).any(|track| {
                renderer.active_slot(track).is_some() || renderer.pending_slot(track).is_some()
            })
    });
    if take.audio.is_empty() && take.midi.is_empty() && !session_playing {
        engine.recording.start_status = if armed_audio { 2 } else { 1 };
    } else {
        engine.recording.start_status = if take.audio.is_empty() && take.midi.is_empty() {
            3
        } else {
            0
        };
        if !take.audio.is_empty() {
            engine.recording.last_audio_start = start;
        }
        for index in 0..engine
            .cached_renderer()
            .map_or(0, |r| r.session_track_count())
        {
            let Some((scene, position, gain)) = engine
                .cached_renderer()
                .and_then(|r| r.active_slot_capture(index, engine.frame()))
            else {
                continue;
            };
            let Some(track) = engine.track_id(index) else {
                continue;
            };
            add_span(
                &mut take,
                track,
                scene as i32,
                start,
                (position, gain),
                slot_warped(engine, index, scene),
            );
        }
        if let Some(source) = take.audio.iter().find_map(|lane| lane.bus) {
            take.bus_capture = engine.runtime.capture_bus(source)?;
        }
        let counting = crate::transport::start_count_in(engine)?;
        take.counted_in = counting;
        if let Some(capture) = &mut take.capture {
            capture.count_in(crate::transport::count_in_frames(engine));
        }
        take.attempt = Some(retry::Attempt::begin(engine, &take));
        seed_held_notes(engine, &mut take)?;
        let start = crate::transport::record_position(engine);
        for lane in &mut take.midi {
            controller::seed_held_pedals(engine, lane, take.pass, start);
        }
        engine.recording.take = Some(take);
        if !counting {
            engine.set_playing(true);
        }
    }
    engine.recording.skipped = skipped;
    if armed_audio && engine.recording.take.is_none() {
        engine.set_playing(true);
    }
    Ok(())
}

pub(crate) fn finish_transport(engine: &mut Engine) -> Result<(), NotaResult> {
    let input = quiesce_input(engine);
    crate::automation::write::finish(engine)?;
    if engine
        .recording
        .take
        .as_ref()
        .is_some_and(|take| take.slots.is_empty())
    {
        finish_take(engine, input)
    } else {
        input
    }
}

pub(crate) use clock::{observe_session_clock, wants_session_clock};

fn stop_take(engine: &mut Engine) -> Result<(), NotaResult> {
    let input = quiesce_input(engine);
    crate::automation::write::set_recording(engine, false)?;
    finish_take(engine, input)
}

fn finish_take(engine: &mut Engine, input: Result<(), NotaResult>) -> Result<(), NotaResult> {
    if engine
        .recording
        .take
        .as_ref()
        .is_some_and(|take| !take.slots.is_empty())
    {
        return session::stop(engine, None, true);
    }
    // A failed native pump may have left a block it could not append.
    if input.is_ok() {
        drain_queued(engine)?;
    }
    finish_taps(engine);
    let Some(mut take) = engine.recording.take.take() else {
        return input;
    };
    if let Err(error) = commit::unpublish_midi(engine, &mut take) {
        engine.recording.take = Some(take);
        return Err(error);
    }
    let end = crate::transport::record_position(engine);
    let span_end = take.session_clock.position(end);
    crate::transport::cancel_count_in(engine);
    for midi in &mut take.midi {
        for held in midi.held.drain(..) {
            if (held.token.is_some() || held.on.source > 0) && end > held.on.start_beat {
                midi.notes.push(TimedNote {
                    on: held.on,
                    end,
                    pass: take.pass,
                    expression: held.expression.finish(&mut engine.note_expressions),
                });
            }
        }
    }
    performance::close_all(&mut take.spans, span_end);
    let rollback = take.started_transport.then_some(take.return_to);
    if let Err(error) = engine.checkpoint_recording_commit(take.attempt.as_ref(), |engine| {
        commit::place(engine, &take, true, None)
    }) {
        take.midi_dirty = true;
        engine.recording.take = Some(take);
        return Err(error);
    }
    if let Some(ret) = rollback {
        engine.set_playing(false);
        engine.seek(ret)?;
    }
    input
}

pub(crate) fn remember_automation(
    engine: &mut Engine,
    base: crate::automation::write::TakeAutomation,
) -> bool {
    let Some(attempt) = engine
        .recording
        .take
        .as_mut()
        .and_then(|take| take.attempt.as_mut())
    else {
        return false;
    };
    attempt.remember_automation(base);
    true
}

pub(crate) fn queue_input(
    engine: &mut Engine,
    input: &[f32],
    channels: usize,
) -> Result<(), NotaResult> {
    let capture_prefix = crate::transport::count_in_frames(engine);
    let Some(take) = &mut engine.recording.take else {
        return Ok(());
    };
    if take.capture.is_some()
        || !take
            .audio
            .iter()
            .any(|lane| lane.active && lane.bus.is_none())
    {
        return Ok(());
    }
    if channels == 0 || !input.len().is_multiple_of(channels) {
        return Err(NotaResult::InvalidArg);
    }
    let frames = input.len() / channels;
    if frames == 0 {
        return Err(NotaResult::InvalidArg);
    }
    if capture_prefix >= frames {
        return Ok(());
    }
    let input = &input[capture_prefix * channels..];
    let frames = frames - capture_prefix;
    if take.pending_frames.saturating_add(frames) > MAX_INPUT_FRAMES {
        return Err(NotaResult::InvalidArg);
    }
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(input.len())
        .map_err(|_| NotaResult::Unknown)?;
    take.blocks
        .try_reserve(1)
        .map_err(|_| NotaResult::Unknown)?;
    samples.extend_from_slice(input);
    take.blocks.push_back(Block { channels, samples });
    take.pending_frames += frames;
    Ok(())
}

fn quiesce_input(engine: &mut Engine) -> Result<(), NotaResult> {
    pump_capture(engine, true)
}

fn pump_capture(engine: &mut Engine, stop: bool) -> Result<(), NotaResult> {
    let input = pump_physical(engine, stop);
    input.and(pump_bus(&mut engine.recording, stop))
}

fn pump_physical(engine: &mut Engine, stop: bool) -> Result<(), NotaResult> {
    let counting = crate::transport::count_in_frames(engine) != 0;
    let rate = engine.sample_rate();
    let Some(take) = &mut engine.recording.take else {
        return Ok(());
    };
    let Some(mut capture) = take.capture.take() else {
        return Ok(());
    };
    let result = crate::sample_rate(rate).and_then(|rate| capture.pump(take, counting, stop, rate));
    engine.runtime.record_input_gaps(capture.take_gap_events());
    take.capture = Some(capture);
    result
}

pub(crate) fn drain_input(engine: &mut Engine) -> Result<(), NotaResult> {
    crate::transport::sync_device_count_in(engine)?;
    pump_capture(engine, false)?;
    drain_queued(engine)?;
    finish_taps(engine);
    session::poll(engine)?;
    let Some(mut take) = engine.recording.take.take() else {
        return Ok(());
    };
    let result = if take.midi_dirty {
        let result = commit::publish_midi(engine, &mut take);
        take.midi_dirty = result.is_err();
        result
    } else {
        Ok(())
    };
    engine.recording.take = Some(take);
    result
}

fn drain_queued(engine: &mut Engine) -> Result<(), NotaResult> {
    let Some(take) = &mut engine.recording.take else {
        return Ok(());
    };
    drain_blocks(take)
}

fn drain_blocks(take: &mut Take) -> Result<(), NotaResult> {
    while let Some(block) = take.blocks.front() {
        append(&mut take.audio, &block.samples, block.channels)?;
        take.pending_frames -= block.samples.len() / block.channels;
        take.blocks.pop_front();
    }
    Ok(())
}

fn append(lanes: &mut [AudioLane], input: &[f32], channels: usize) -> Result<(), NotaResult> {
    let frames = input.len() / channels;
    let captured = lanes.iter().map(|lane| lane.captured.len()).sum::<usize>();
    let hardware = |lane: &AudioLane| lane.active && lane.bus.is_none();
    let active = lanes.iter().filter(|lane| hardware(lane)).count();
    if captured.saturating_add(frames.saturating_mul(active)) > MAX_CAPTURED_TOTAL_FRAMES {
        return Err(NotaResult::Unknown);
    }
    for lane in lanes.iter_mut().filter(|lane| hardware(lane)) {
        if lane.captured.len().saturating_add(frames) > MAX_TAKE_FRAMES {
            return Err(NotaResult::Unknown);
        }
        lane.captured
            .try_reserve(frames)
            .map_err(|_| NotaResult::Unknown)?;
    }
    for lane in lanes.iter_mut().filter(|lane| hardware(lane)) {
        lane.captured
            .extend(input.chunks_exact(channels).map(|frame| {
                let sample = |channel: usize| {
                    frame
                        .get(channel)
                        .copied()
                        .filter(|s| s.is_finite())
                        .unwrap_or(0.0)
                };
                let left = sample(lane.first);
                [
                    left,
                    if lane.width == 1 {
                        left
                    } else {
                        sample(lane.first + 1)
                    },
                ]
            }));
    }
    Ok(())
}

fn record_bus(engine: &Engine, destination: i32, source: i64) -> Option<NodeId> {
    match source {
        -1 => Some(NodeId::Master),
        value if value >= 2 => {
            let index = usize::try_from(value - 2).ok()?;
            engine
                .track_id(index)
                .filter(|track| *track != destination)?;
            Some(NodeId::Track(index))
        }
        _ => None,
    }
}

pub(crate) fn append_bus(
    state: &mut RecordingState,
    source: NodeId,
    samples: &[[f32; 2]],
) -> Result<(), NotaResult> {
    let Some(take) = &mut state.take else {
        return Ok(());
    };
    if take.bus_capture.is_some() {
        return Ok(());
    }
    let Some(index) = take
        .audio
        .iter()
        .position(|lane| lane.active && lane.bus == Some(source))
    else {
        return Ok(());
    };
    bus_storage(take, index, samples.len())?.copy_from_slice(samples);
    Ok(())
}

fn pump_bus(state: &mut RecordingState, stop: bool) -> Result<(), NotaResult> {
    let Some(take) = &mut state.take else {
        return Ok(());
    };
    let Some(mut input) = take.bus_capture.take() else {
        return Ok(());
    };
    let failed = input.fault().is_some();
    if stop || failed {
        input.seal();
    }
    let Some(index) = take.audio.iter().position(|lane| lane.bus.is_some()) else {
        return Ok(());
    };
    let count = input.available_frames();
    let target = match bus_storage(take, index, count) {
        Ok(target) => target,
        Err(err) => {
            input.seal();
            take.bus_capture = Some(input);
            return Err(err);
        }
    };
    let read = input.read(target);
    debug_assert_eq!(read, count);
    if failed {
        take.audio[index].active = false;
        return Err(NotaResult::AudioDevice);
    }
    take.bus_capture = Some(input);
    Ok(())
}

fn bus_storage(
    take: &mut Take,
    index: usize,
    frames: usize,
) -> Result<&mut [[f32; 2]], NotaResult> {
    let captured = take
        .audio
        .iter()
        .map(|lane| lane.captured.len())
        .sum::<usize>();
    let lane = &mut take.audio[index];
    if lane.captured.len().saturating_add(frames) > MAX_TAKE_FRAMES
        || captured.saturating_add(frames) > MAX_CAPTURED_TOTAL_FRAMES
    {
        return Err(NotaResult::Unknown);
    }
    lane.captured
        .try_reserve(frames)
        .map_err(|_| NotaResult::Unknown)?;
    let offset = lane.captured.len();
    lane.captured.resize(offset + frames, [0.0; 2]);
    Ok(&mut lane.captured[offset..])
}

pub(crate) fn disarm_track(engine: &mut Engine, track: i32) -> Result<(), NotaResult> {
    if session::slot_recording(engine, track).is_some() {
        return session::stop(engine, Some(track), true);
    }
    if let Some(take) = &engine.recording.take
        && take.capture.is_some()
        && take
            .audio
            .iter()
            .any(|lane| lane.track == track && lane.bus.is_none())
    {
        let last = !take
            .audio
            .iter()
            .any(|lane| lane.track != track && lane.active && lane.bus.is_none());
        pump_physical(engine, last)?;
    }
    if engine.recording.take.as_ref().is_some_and(|take| {
        take.audio
            .iter()
            .any(|lane| lane.track == track && lane.bus.is_some())
    }) {
        pump_bus(&mut engine.recording, true)?;
    }
    drain_queued(engine)?;
    let Some(mut take) = engine.recording.take.take() else {
        return Ok(());
    };
    if take.spans.iter().any(|span| span.wire.track_id == track)
        && let Some(lane) = take.midi.iter_mut().find(|lane| lane.track == track)
    {
        let end = take
            .session_clock
            .position(crate::transport::record_position(engine));
        lane.capturing = false;
        for held in lane.held.drain(..) {
            if end - held.on.start_beat >= 1.0 / 64.0 {
                lane.notes.push(TimedNote {
                    on: held.on,
                    end,
                    pass: take.pass,
                    expression: held.expression.finish(&mut engine.note_expressions),
                });
            }
        }
        take.midi_dirty = true;
        engine.recording.take = Some(take);
        return Ok(());
    }
    let midi = take.midi.iter().any(|lane| lane.track == track);
    let audio = take.audio.iter().any(|lane| lane.track == track);
    if midi || audio {
        if let Err(error) = commit::unpublish_midi(engine, &mut take)
            .and_then(|()| commit::place(engine, &take, midi, Some(track)))
        {
            take.midi_dirty = true;
            engine.recording.take = Some(take);
            return Err(error);
        }
        take.audio.retain(|lane| lane.track != track);
        take.midi.retain(|lane| lane.track != track);
        take.midi_dirty = true;
        if let Some(attempt) = &mut take.attempt {
            attempt.keep_track(track);
        }
    }
    if !take.audio.is_empty() || !take.midi.is_empty() || !take.spans.is_empty() {
        engine.recording.take = Some(take);
    }
    Ok(())
}

pub(crate) fn receives_session_midi(engine: &Engine, track: i32) -> bool {
    engine.recording.take.as_ref().is_some_and(|take| {
        take.slots.iter().any(|slot| slot.track == track)
            && take.midi.iter().any(|lane| lane.track == track)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_push_midi_for_test(
    engine: *mut NotaEngine,
    source: i32,
    status: i32,
    channel: i32,
    first: i32,
    second: i32,
) {
    access(engine, (), (), |engine| {
        let _ = crate::audio::AudioState::push_midi_message_for_test(
            engine, source, status, channel, first, second,
        );
    });
}

fn recording_source(engine: &Engine, from: i32, destination: i32, original: i32) -> Option<i32> {
    // Device callbacks use the existing submitted-input recorder. Offline rendering
    // captures routed sources from the post-FX wire.
    if engine.runtime.has_output() {
        let destination = engine.track_index(destination)?;
        let source = engine.track_index(from)?;
        let track = &engine.document().manifest()["tracks"][destination];
        let mut sources = track_io::midi_source_indices(track).peekable();
        if sources.peek().is_some() {
            return sources.any(|candidate| candidate == source).then_some(from);
        }
    }
    (from == destination).then_some(original)
}

fn recording_lanes(engine: &Engine, track: i32, source: i32) -> ([(usize, i32); MAX_LANES], usize) {
    let mut routed = [(0, 0); MAX_LANES];
    let mut count = 0;
    if let Some(take) = &engine.recording.take {
        for (index, lane) in take.midi.iter().enumerate() {
            if lane.capturing
                && let Some(source) = recording_source(engine, track, lane.track, source)
            {
                routed[count] = (index, source);
                count += 1;
            }
        }
    }
    (routed, count)
}

fn seed_held_notes(engine: &Engine, take: &mut Take) -> Result<(), NotaResult> {
    let now = crate::transport::record_position(engine);
    for lane in &mut take.midi {
        for press in &engine.recording.presses {
            if let Some(source) =
                recording_source(engine, press.track, lane.track, press.note.source)
            {
                lane.held.push(HeldNote {
                    on: NotaRecordHeldNote {
                        source,
                        start_beat: press.rolling_beat.unwrap_or(now).min(now),
                        ..press.note
                    },
                    token: None,
                    down: true,
                    expression: Default::default(),
                });
            }
        }
        routed::seed(engine, lane, now, false)?;
    }
    Ok(())
}

pub(crate) fn record_midi(
    engine: &mut Engine,
    track: i32,
    pitch: u8,
    velocity: f32,
    down: bool,
    source: i32,
) {
    let beat = crate::transport::record_position(engine);
    let note = NotaRecordHeldNote {
        pitch: i32::from(pitch),
        source,
        start_beat: beat,
        velocity,
    };
    let rolling_beat = engine.playing().then_some(beat);
    let awaiting_attack = engine.recording.take.as_ref().is_some_and(|take| {
        take.slots.is_empty()
            && take
                .midi
                .iter()
                .any(|lane| lane.capturing && lane.track == track)
    });
    let presses = &mut engine.recording.presses;
    presses.retain(|press| {
        press.track != track || press.note.pitch != note.pitch || press.note.source != source
    });
    if down && velocity > 0.0 {
        presses.push(Press {
            track,
            note,
            rolling_beat,
            awaiting_attack,
        });
    }

    let (routed, count) = recording_lanes(engine, track, source);
    let Some(take) = &mut engine.recording.take else {
        return;
    };
    for &(index, source) in &routed[..count] {
        let slot = take
            .slots
            .iter()
            .find(|slot| slot.track == take.midi[index].track);
        let beat = slot.map_or(beat, |slot| beat.max(slot.start_beat));
        record_midi_lane(
            take,
            index,
            NotaRecordHeldNote {
                source,
                start_beat: beat,
                ..note
            },
            down,
            &mut engine.note_expressions,
        );
    }
}

pub(crate) fn record_expression(
    engine: &mut Engine,
    track: i32,
    source: i32,
    pitch: u8,
    dimension: ExpressionDimension,
    value: f32,
) -> Result<(), NotaResult> {
    let beat = crate::transport::record_position(engine);
    let (routed, count) = recording_lanes(engine, track, source);
    let Some(take) = &mut engine.recording.take else {
        return Ok(());
    };
    for &(index, source) in &routed[..count] {
        if let Some(held) = take.midi[index]
            .held
            .iter_mut()
            .find(|held| held.on.pitch == i32::from(pitch) && held.on.source == source)
        {
            let offset = (beat - held.on.start_beat).max(0.0) as f32;
            held.expression.push(dimension, offset, value)?;
        }
    }
    Ok(())
}

fn record_midi_lane(
    take: &mut Take,
    index: usize,
    note: NotaRecordHeldNote,
    down: bool,
    store: &mut Vec<Vec<crate::track_clip::NotaExprPoint>>,
) {
    let beat = note.start_beat;
    let writing_note = down && note.velocity > 0.0;
    if writing_note {
        take.replace_earlier_passes();
    }
    let lane = &mut take.midi[index];
    if let Some(index) = lane
        .held
        .iter()
        .position(|held| held.on.pitch == note.pitch && held.on.source == note.source)
    {
        let held = lane.held.remove(index);
        // A second press by the same owner also closes the previous attack.
        let tap = beat >= 0.0 && beat == held.on.start_beat && take.slots.is_empty();
        if tap || (beat > held.on.start_beat && beat > 0.0) {
            let recorded = TimedNote {
                on: held.on,
                end: beat,
                pass: take.pass,
                expression: held.expression.finish(store),
            };
            if tap {
                lane.taps.push(recorded);
                lane.notes.reserve(lane.taps.len());
            } else {
                take.midi_dirty = true;
                lane.notes.push(recorded);
            }
        }
    }
    if writing_note {
        lane.held.push(HeldNote {
            on: note,
            token: None,
            down: true,
            expression: Default::default(),
        });
    }
}

// Direct input has no sample timestamps. Its first rendered block determines
// the length of a tap. Native output is polled on the control thread.
pub(crate) fn finish_taps(engine: &mut Engine) {
    let Some(take) = &engine.recording.take else {
        return;
    };
    if take.midi.iter().all(|lane| lane.taps.is_empty())
        && !engine
            .recording
            .presses
            .iter()
            .any(|press| press.awaiting_attack)
    {
        return;
    }
    let now = crate::transport::record_position(engine);
    let frames = engine
        .runtime
        .running_config()
        .and_then(|c| c.buffer_frames);
    let mut take = engine.recording.take.take().unwrap();
    let loop_end = take
        .loop_window
        .map(|w| take.beat_after_frames(w.beat, w.frames));
    for lane in &mut take.midi {
        // A press queued behind a carried release has not sounded yet.
        let mut attacks = engine.rendered_keys(lane.track).unwrap_or(u128::MAX);
        for tap in lane.taps.extract_if(.., |tap| {
            let start = tap.on.start_beat;
            let mut end = if now < start {
                loop_end.unwrap_or(now)
            } else {
                now
            };
            if let Some(frames) = frames {
                let seconds =
                    take.tempo.seconds_at(start) + f64::from(frames) / f64::from(take.rate);
                end = end.min(take.tempo.beat_at_seconds(seconds));
            }
            if end <= start {
                return false;
            }
            let bit = 1u128 << tap.on.pitch;
            if attacks & bit == 0 {
                tap.on.start_beat = end;
                return false;
            }
            attacks &= !bit;
            tap.end = end;
            true
        }) {
            take.midi_dirty = true;
            lane.notes.push(tap);
        }

        // A burst can end with a sustained key. The pitch receipt belongs
        // to the older tap first, then to the final press on a later block.
        for press in engine
            .recording
            .presses
            .iter_mut()
            .filter(|press| press.awaiting_attack && press.track == lane.track)
        {
            let Some(held) = lane.held.iter_mut().find(|held| {
                held.token.is_none()
                    && held.on.pitch == press.note.pitch
                    && held.on.source == press.note.source
            }) else {
                press.awaiting_attack = false;
                continue;
            };
            if held.on.start_beat == now {
                continue;
            }
            if attacks & (1u128 << press.note.pitch) != 0 {
                press.awaiting_attack = false;
            } else {
                held.on.start_beat = now;
                press.rolling_beat = Some(now);
            }
        }
    }
    engine.recording.take = Some(take);
}

pub(crate) use commit::playback_without_linear_preview;
pub(crate) use controller::{controller_fold_selftest, record_control};

pub(crate) enum ArrangementAdvance {
    Rendered { first_frame: u64, frames: usize },
    Wraps(usize),
}

pub(crate) fn advance_arrangement(engine: &mut Engine, advance: ArrangementAdvance, replace: bool) {
    let Some(take) =
        engine.recording.take.as_mut().filter(|take| {
            take.slots.is_empty() && (!take.midi.is_empty() || !take.spans.is_empty())
        })
    else {
        return;
    };
    let Some(window) = take.loop_window else {
        return;
    };
    let wraps = match advance {
        ArrangementAdvance::Wraps(wraps) => wraps,
        ArrangementAdvance::Rendered {
            first_frame,
            frames,
        } => {
            let begin = take
                .tempo
                .sample_at(window.beat, f64::from(take.rate))
                .round() as u64;
            let end = begin.saturating_add(window.frames as u64);
            let first = if first_frame >= end {
                begin
            } else {
                first_frame
            };
            let elapsed = first.saturating_add(frames as u64);
            if elapsed < end {
                return;
            }
            1 + ((elapsed - end) / window.frames as u64) as usize
        }
    };
    let loop_end = take.beat_after_frames(window.beat, window.frames);
    for _ in 0..wraps {
        performance::rollover(&mut take.spans, window.beat, loop_end);
        for lane in &mut take.midi {
            for held in &mut lane.held {
                let carry = held.expression.carry();
                let expression = std::mem::replace(&mut held.expression, carry);
                if loop_end - held.on.start_beat >= 1.0 / 64.0 {
                    take.midi_dirty = true;
                    lane.notes.push(TimedNote {
                        on: held.on,
                        end: loop_end,
                        pass: take.pass,
                        expression: expression.finish(&mut engine.note_expressions),
                    });
                }
                held.on.start_beat = window.beat;
            }
        }
        take.pass += 1;
        take.pass_replace = replace;
        take.replace_triggered = false;
    }
}

fn add_span(
    take: &mut Take,
    track: i32,
    slot: i32,
    beat: f64,
    (position, gain): (f64, f32),
    warped: bool,
) {
    if !take.slots.is_empty()
        || take
            .audio
            .iter()
            .any(|lane| lane.active && lane.track == track)
    {
        return;
    }
    performance::begin(
        &mut take.spans,
        performance::Span {
            wire: NotaPassSpan {
                track_id: track,
                slot,
                start_beat: beat,
                end_beat: beat,
                slot_pos: position,
                open: 1,
                warped: i32::from(warped),
            },
            gain,
        },
    );
}

fn slot_warped(engine: &Engine, index: usize, scene: usize) -> bool {
    engine.document().manifest()["tracks"][index]["sessionSlots"]
        .as_array()
        .and_then(|slots| {
            slots
                .iter()
                .find(|slot| slot["scene"].as_u64() == Some(scene as u64))
        })
        .is_some_and(|slot| slot["audio"]["warpEnabled"].as_i64().unwrap_or(0) != 0)
}

fn launch_beat(engine: &Engine, track: usize, beat: f64) -> f64 {
    let beats_per_frame = engine.bpm() / (60.0 * engine.sample_rate());
    ndms_recording::launch_beat(engine.document().manifest(), track, beat, beats_per_frame)
}

pub(crate) fn session_transition(engine: &mut Engine, event: &SessionTransition) {
    let Some(track) = engine.track_id(event.track) else {
        return;
    };
    let warped = slot_warped(engine, event.track, event.scene);
    let phase_and_gain = event
        .capture
        .map_or((0.0, 1.0), |capture| (capture.phase(), capture.gain()));
    let session_beat = engine.cached_renderer().and_then(|renderer| {
        renderer
            .observed_session_clock(event.frame)
            .map(|clock| clock.beat)
            .or_else(|| (event.frame == renderer.position()).then(|| renderer.session_beat()))
    });
    let fraction = engine.frame_fraction();
    let Some(take) = &engine.recording.take else {
        return;
    };
    let beat = take.session_clock.transition_beat(
        take.tempo
            .beat_at_sample(event.frame as f64 + fraction, f64::from(take.rate)),
        session_beat,
    );
    let beat = launch_beat(engine, event.track, beat);
    let Some(take) = &mut engine.recording.take else {
        return;
    };
    if event.started {
        add_span(
            take,
            track,
            event.scene as i32,
            beat,
            phase_and_gain,
            warped,
        );
    } else {
        performance::close_matching(&mut take.spans, beat, |span| {
            span.track_id == track && span.slot == event.scene as i32
        });
    }
}

pub(crate) fn record_test_track(
    engine: &mut Engine,
    track: i32,
    input: &[f32],
    channels: usize,
    start_beat: f64,
) -> Result<bool, NotaResult> {
    let Some((first, width)) = track_io::input_pick(engine, track) else {
        return Ok(false);
    };
    record_single(
        engine,
        lane(track, first, width),
        input,
        channels,
        start_beat,
    )
}

pub(crate) fn record_test_stereo(
    engine: &mut Engine,
    track: i32,
    input: &[f32],
    start_beat: f64,
) -> Result<bool, NotaResult> {
    record_single(engine, lane(track, 0, 2), input, 2, start_beat)
}

fn record_single(
    engine: &mut Engine,
    lane: AudioLane,
    input: &[f32],
    channels: usize,
    start: f64,
) -> Result<bool, NotaResult> {
    let Some(index) = engine.track_index(lane.track) else {
        return Ok(false);
    };
    if engine.document().manifest()["tracks"][index]["type"]
        .as_i64()
        .unwrap_or(0)
        != 0
        || engine.recording.take.is_some()
        || input.is_empty()
        || channels == 0
        || !input.len().is_multiple_of(channels)
    {
        return Ok(false);
    }
    let mut take = setup_take(engine, start)?;
    take.audio.push(lane);
    append(&mut take.audio, input, channels)?;
    commit::place(engine, &take, false, None)?;
    engine.recording.last_audio_start = start;
    Ok(true)
}

fn record_armed(
    engine: &mut Engine,
    input: &[f32],
    channels: usize,
    start: f64,
    disarm: Option<(i32, usize)>,
) -> Result<i32, NotaResult> {
    if engine.recording.take.is_some() || input.is_empty() {
        return Ok(0);
    }
    let mut take = setup_take(engine, start)?;
    let mut skipped = Vec::new();
    select_lanes(engine, &mut take, channels, &mut skipped, false, false);
    engine.recording.skipped = skipped;
    let count = take.audio.len() as i32;
    if count == 0 {
        return Ok(0);
    }
    let frames = input.len() / channels;
    let boundary = disarm
        .map(|(track, at)| (track, at.div_ceil(1024) * 1024))
        .filter(|(_, at)| *at < frames);
    if let Some((track, boundary)) = boundary {
        append(&mut take.audio, &input[..boundary * channels], channels)?;
        if let Some(lane) = take.audio.iter_mut().find(|lane| lane.track == track) {
            lane.active = false;
        }
        append(&mut take.audio, &input[boundary * channels..], channels)?;
        if engine.track_index(track).is_some() {
            engine.set_track_field(track, "armed", Value::Bool(false))?;
        }
    } else {
        append(&mut take.audio, input, channels)?;
    }
    commit::place(engine, &take, false, None)?;
    engine.recording.last_audio_start = start;
    Ok(count)
}

/// The input address must supply frames * channels readable floats for the duration.
unsafe fn input<'a>(samples: *const f32, frames: i32, channels: i32) -> Option<(&'a [f32], usize)> {
    let count = usize::try_from(frames).ok()?;
    let channels = usize::try_from(channels).ok()?;
    if samples.is_null()
        || !samples.is_aligned()
        || count == 0
        || count > MAX_INPUT_FRAMES
        || !(1..=64).contains(&channels)
    {
        return None;
    }
    Some((
        unsafe { slice::from_raw_parts(samples, count.checked_mul(channels)?) },
        channels,
    ))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_recording(engine: *mut NotaEngine, enabled: i32) -> NotaResult {
    change(engine, |engine| {
        if enabled == 0 {
            stop_take(engine)
        } else {
            start_take(engine)?;
            crate::automation::write::set_recording(engine, true)
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_is_recording(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| i32::from(engine.recording.active()))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_retry_take(engine: *mut NotaEngine) -> i32 {
    access(engine, 0, -1, |engine| {
        if quiesce_input(engine).is_err() {
            return -1;
        }
        let Some(old) = engine.recording.take.take() else {
            return 0;
        };
        if !old.slots.is_empty() {
            if session::retry(engine, &old).unwrap_or(false) {
                return 2;
            }
            engine.recording.take = Some(old);
            return -1;
        }
        if retry::arrangement(engine, &old)
            .and_then(|()| start_take(engine))
            .is_err()
        {
            engine.recording.take = Some(old);
            return -1;
        }
        let Some(retried) = &mut engine.recording.take else {
            engine.recording.take = Some(old);
            return -1;
        };
        retried.started_transport = old.started_transport;
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_record_start_status(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| engine.recording.start_status)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_audio_record_track(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| {
        engine
            .recording
            .take
            .as_ref()
            .and_then(|take| take.lane(0))
            .map_or(0, |lane| lane.track)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_audio_record_start_beat(engine: *const NotaEngine) -> f64 {
    access(engine, 0.0, 0.0, |engine| engine.recording.last_audio_start)
}

fn length(engine: *const NotaEngine, track: i32) -> f64 {
    access(engine, 0.0, 0.0, |engine| {
        let Some(take) = &engine.recording.take else {
            return 0.0;
        };
        let Some(lane) = take.lane(track) else {
            return 0.0;
        };
        let origin = take.preview_origin();
        take.beat_after_frames(origin, take.preview_len(lane)) - origin
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_audio_record_length_beats(engine: *const NotaEngine) -> f64 {
    length(engine, 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_audio_record_length_beats_of(
    engine: *const NotaEngine,
    track: i32,
) -> f64 {
    if track <= 0 {
        0.0
    } else {
        length(engine, track)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_audio_record_channels(engine: *const NotaEngine, track: i32) -> i32 {
    if track <= 0 {
        return 0;
    }
    access(engine, 0, 0, |engine| {
        engine
            .recording
            .take
            .as_ref()
            .and_then(|take| take.lane(track))
            .map_or(0, |lane| lane.width as i32)
    })
}

/// # Safety
/// A non-null output must provide capacity for cap i32 elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_recording_tracks(
    engine: *const NotaEngine,
    out: *mut i32,
    cap: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Some(take) = &engine.recording.take else {
            return 0;
        };
        let active = take.audio.iter().filter(|lane| lane.active);
        if !out.is_null() && out.is_aligned() {
            for (index, lane) in active.clone().take(cap.max(0) as usize).enumerate() {
                unsafe { out.add(index).write(lane.track) };
            }
        }
        active.count() as i32
    })
}

/// # Safety
/// Each non-null output must provide capacity for cap i32 elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_record_skipped(
    engine: *const NotaEngine,
    tracks: *mut i32,
    reasons: *mut i32,
    cap: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let skipped = &engine.recording.skipped;
        for (index, &(track, reason)) in skipped.iter().take(cap.max(0) as usize).enumerate() {
            if !tracks.is_null() && tracks.is_aligned() {
                unsafe { tracks.add(index).write(track) };
            }
            if !reasons.is_null() && reasons.is_aligned() {
                unsafe { reasons.add(index).write(reason) };
            }
        }
        skipped.len() as i32
    })
}

unsafe fn peaks(
    engine: *const NotaEngine,
    track: i32,
    channel: i32,
    out: *mut f32,
    points: i32,
    range: Option<(f64, f64)>,
) -> i32 {
    let Ok(points) = usize::try_from(points) else {
        return 0;
    };
    if out.is_null() || !out.is_aligned() || !(1..=MAX_PREVIEW_BUCKETS).contains(&points) {
        return 0;
    }
    access(engine, 0, 0, |engine| {
        let Some(take) = &engine.recording.take else {
            return 0;
        };
        let Some(lane) = take.lane(track) else {
            return 0;
        };
        preview_peaks(
            take,
            lane,
            channel,
            points,
            range,
            |bucket, [min, max]| unsafe {
                out.add(bucket * 2).write(min);
                out.add(bucket * 2 + 1).write(max);
            },
        )
    })
}

fn preview_peaks(
    take: &Take,
    lane: &AudioLane,
    channel: i32,
    points: usize,
    range: Option<(f64, f64)>,
    mut emit: impl FnMut(usize, [f32; 2]),
) -> i32 {
    let total = take.preview_len(lane);
    if total == 0 {
        return 0;
    }
    let (buckets, endpoints) = if let Some((from, to)) = range {
        if !from.is_finite() || !to.is_finite() || to <= from {
            return 0;
        }
        let origin = take.preview_origin();
        let start_seconds = take.tempo.seconds_at(origin);
        let first = take.tempo.seconds_at(origin + from);
        let last = take.tempo.seconds_at(origin + to);
        (points, Some((start_seconds, first, last)))
    } else {
        (points.min(total), None)
    };
    for bucket in 0..buckets {
        let (begin, end) = if let Some((origin, first, last)) = endpoints {
            let frame = |i| {
                (first + i as f64 / buckets as f64 * (last - first) - origin) * f64::from(take.rate)
            };
            (
                frame(bucket).floor().max(0.0) as usize,
                (frame(bucket + 1).ceil().max(0.0) as usize).min(total),
            )
        } else {
            (bucket * total / buckets, (bucket + 1) * total / buckets)
        };
        let (min, max) = if begin >= end {
            (1.0, -1.0)
        } else {
            let sample = |index| {
                let [left, right] = take.preview_frame(lane, index);
                match channel {
                    1 => left,
                    2 => right,
                    _ => 0.5 * (left + right),
                }
            };
            let initial = sample(begin);
            (begin + 1..end)
                .map(sample)
                .fold((initial, initial), |(min, max), sample| {
                    (min.min(sample), max.max(sample))
                })
        };
        emit(bucket, [min, max]);
    }
    buckets as i32
}

/// # Safety
/// The output must provide two writable floats per requested point.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_audio_record_peaks(
    engine: *const NotaEngine,
    out: *mut f32,
    points: i32,
) -> i32 {
    unsafe { peaks(engine, 0, 0, out, points, None) }
}

/// # Safety
/// The output must provide two writable floats per requested point.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_audio_record_peaks_of(
    engine: *const NotaEngine,
    track: i32,
    out: *mut f32,
    points: i32,
) -> i32 {
    if track <= 0 {
        0
    } else {
        unsafe { peaks(engine, track, 0, out, points, None) }
    }
}

/// # Safety
/// The output must provide two writable floats per requested point.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_audio_record_peaks_range(
    engine: *const NotaEngine,
    track: i32,
    out: *mut f32,
    points: i32,
    from: f64,
    to: f64,
) -> i32 {
    if track <= 0 {
        0
    } else {
        unsafe { peaks(engine, track, 0, out, points, Some((from, to))) }
    }
}

/// # Safety
/// The output must provide two writable floats per requested point.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_audio_record_peaks_range_ch(
    engine: *const NotaEngine,
    track: i32,
    channel: i32,
    out: *mut f32,
    points: i32,
    from: f64,
    to: f64,
) -> i32 {
    if track <= 0 {
        0
    } else {
        unsafe { peaks(engine, track, channel, out, points, Some((from, to))) }
    }
}

/// # Safety
/// A non-null output must provide capacity for cap NotaPassSpan records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_session_pass_spans(
    engine: *const NotaEngine,
    out: *mut NotaPassSpan,
    cap: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Some(take) = &engine.recording.take else {
            return 0;
        };
        let now = take.session_clock.position(engine.position());
        if !out.is_null() && out.is_aligned() {
            for (index, mut span) in take
                .spans
                .iter()
                .map(|span| span.wire)
                .take(cap.max(0) as usize)
                .enumerate()
            {
                if span.open != 0 {
                    span.end_beat = now.max(span.start_beat);
                }
                unsafe { out.add(index).write(span) };
            }
        }
        take.spans.len().min(i32::MAX as usize) as i32
    })
}

/// # Safety
/// A non-null out has room for cap records. Each optional scalar must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_record_held_notes(
    engine: *const NotaEngine,
    out: *mut NotaRecordHeldNote,
    cap: i32,
    track_id: *mut i32,
    session_scene: *mut i32,
    now_beat: *mut f64,
) -> i32 {
    let mut track = 0;
    let mut scene = -1;
    let mut now = 0.0;
    let count = access(engine, 0, 0, |engine| {
        let Some(take) = &engine.recording.take else {
            return 0;
        };
        let Some(lane) = take.midi.first() else {
            return 0;
        };
        track = lane.track;
        let origin = take
            .slots
            .iter()
            .find(|slot| slot.track == track)
            .map_or(0.0, |slot| {
                scene = slot.scene;
                slot.start_beat
            });
        now = crate::transport::record_position(engine) - origin;
        if scene >= 0 {
            now = now.max(0.0);
        }
        if !out.is_null() && out.is_aligned() {
            for (index, mut note) in lane
                .held
                .iter()
                .map(|held| held.on)
                .take(cap.max(0) as usize)
                .enumerate()
            {
                note.start_beat -= origin;
                note.source = i32::from(note.source >= 0);
                unsafe { out.add(index).write(note) };
            }
        }
        lane.held.len().min(i32::MAX as usize) as i32
    });
    if !track_id.is_null() && track_id.is_aligned() {
        unsafe { track_id.write(track) };
    }
    if !session_scene.is_null() && session_scene.is_aligned() {
        unsafe { session_scene.write(scene) };
    }
    if !now_beat.is_null() && now_beat.is_aligned() {
        unsafe { now_beat.write(now) };
    }
    count
}

/// # Safety
/// The input must supply frames * channels readable floats for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_take_record_test_armed(
    engine: *mut NotaEngine,
    samples: *const f32,
    channels: i32,
    frames: i32,
    start: f64,
) -> i32 {
    let Some((samples, channels)) = (unsafe { input(samples, frames, channels) }) else {
        return 0;
    };
    access(engine, 0, 0, |engine| {
        record_armed(engine, samples, channels, start, None).unwrap_or(0)
    })
}

/// # Safety
/// The input must supply frames * channels readable floats for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_take_record_test_armed_disarm(
    engine: *mut NotaEngine,
    samples: *const f32,
    channels: i32,
    frames: i32,
    start: f64,
    track: i32,
    at: i32,
) -> i32 {
    let Some((samples, channels)) = (unsafe { input(samples, frames, channels) }) else {
        return 0;
    };
    access(engine, 0, 0, |engine| {
        record_armed(
            engine,
            samples,
            channels,
            start,
            usize::try_from(at).ok().map(|at| (track, at)),
        )
        .unwrap_or(0)
    })
}

/// # Safety
/// The input must supply frames * channels readable floats for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_input_block_test(
    engine: *mut NotaEngine,
    samples: *const f32,
    frames: i32,
    channels: i32,
) {
    let Some((samples, channels)) = (unsafe { input(samples, frames, channels) }) else {
        return;
    };
    let _ = change(engine, |engine| queue_input(engine, samples, channels));
}
