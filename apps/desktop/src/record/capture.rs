// SPDX-License-Identifier: AGPL-3.0-only

pub(crate) fn midi_source_uid(id: i32) -> String {
    #[cfg(target_os = "macos")]
    return id.to_string();
    #[cfg(not(target_os = "macos"))]
    format!("ndms-midi-port:{id}")
}

fn physical_midi_routes(
    track: &ndms_session::MidiInputRouting,
    settings: &Settings,
    slot: bool,
) -> Vec<(i32, u16)> {
    let channel = if slot && matches!(track, ndms_session::MidiInputRouting::Ports(_)) {
        0
    } else {
        settings.midi_channel
    };
    settings
        .midi_ports
        .iter()
        .filter_map(|&id| {
            let channels = capture_midi_channels(track, Some(&midi_source_uid(id)), channel);
            (channels != 0).then_some((id, channels))
        })
        .collect()
}

fn capture_midi_channels(
    route: &ndms_session::MidiInputRouting,
    uid: Option<&str>,
    channel: u8,
) -> u16 {
    let selected_channel = match channel {
        0 => u16::MAX,
        1..=16 => 1 << (channel - 1),
        _ => 0,
    };
    route.channels_for(uid) & selected_channel
}

mod live_edit;
mod live_tempo;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod midi;
mod slot_tempo;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub(crate) use midi::host_time;
#[cfg(all(
    test,
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
pub(super) use midi::set_host_time;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ndms_engine::{HardwareMonitorRoute, NodeId};
use ndms_io::{
    ChannelPair, Input, InputChannels, InputDevice, InputRoute, InputStatus, OutputMonitor,
};
use ndms_realtime::{BusCapture, GraphStamp, SessionEvent, SessionEventKind};
use ndms_recording::{
    AudioRoute, CaptureStats, MidiMode, MidiRoute, ProjectLoop, Recorder, RecordingConfig,
    RecordingError, RecordingSpan as Range, SessionTempoAnchor, Source,
};
use ndms_recording::{SessionSpan, SessionWrap};
use ndms_session::{ProjectSession, SessionTakePlan, Stamp};
use ndms_transport::TempoMap;
use serde_json::Value;

use super::{Finished, Origin, RECORDING_STOP_GRACE, parameters::Write};
use crate::playback::{ArrangementCountIn, ArrangementRolling, Playback};
use crate::settings::input_setup::channels_enabled;

#[derive(Clone, PartialEq)]
pub(super) struct Settings {
    pub(super) audio_device: Option<String>,
    pub(super) input_port: Option<ndms_io::InputPort>,
    #[cfg(test)]
    pub(super) test_device: Option<ndms_io::InputPort>,
    /// Why the system keeps the input from this take.
    pub(super) input_denied: Option<String>,
    pub(super) disabled_inputs: std::collections::BTreeSet<u16>,
    pub(super) midi_ports: Vec<i32>,
    pub(super) midi_mpe: crate::settings::MpeInputPreferences,
    pub(super) gamepad: bool,
    pub(super) midi_channel: u8,
    pub(super) midi_replace: bool,
    pub(super) delay_in: u32,
    pub(super) delay_out: u32,
    pub(super) loop_enabled: bool,
    pub(super) loop_beats: f64,
    pub(super) punch_enabled: bool,
    pub(super) punch_in: f64,
    pub(super) punch_out: f64,
    pub(super) session_slots: bool,
    pub(super) count_in_bars: u8,
    pub(super) multi_audio_routes: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            audio_device: None,
            input_port: None,
            #[cfg(test)]
            test_device: None,
            input_denied: None,
            disabled_inputs: Default::default(),
            midi_ports: Vec::new(),
            midi_mpe: Default::default(),
            gamepad: false,
            midi_channel: 0,
            midi_replace: false,
            delay_in: 0,
            delay_out: 0,
            loop_enabled: false,
            loop_beats: 4.0,
            punch_enabled: false,
            punch_in: 0.0,
            punch_out: 4.0,
            session_slots: false,
            count_in_bars: 0,
            multi_audio_routes: false,
        }
    }
}

impl Settings {
    pub(super) fn input_device(&self) -> Result<InputDevice, String> {
        if let Some(error) = &self.input_denied {
            return Err(error.clone());
        }
        let id = self
            .audio_device
            .as_deref()
            .ok_or("No audio input was found. Connect one or select it in Recording.")?;
        let port = self.input_port.as_ref();
        #[cfg(test)]
        let port = port.or(self.test_device.as_ref());
        if let Some(port) = port {
            let device = port.device();
            if device.config().device_id != id {
                return Err("The selected audio input changed.".into());
            }
            Ok(device)
        } else {
            InputDevice::select(id).map_err(|error| error.to_string())
        }
    }
}

fn armed_audio(track: &Value) -> bool {
    track["armed"] == true && track["type"].as_i64().unwrap_or_default() == 0
}

/// Whether a take on this track reads an input of the audio device.
pub(super) fn records_hardware(track: &Value) -> bool {
    track["type"].as_i64().unwrap_or_default() == 0 && physical_input(track)
}

fn physical_input(track: &Value) -> bool {
    track["recordInput"].is_null() || track["recordInput"].as_i64() == Some(0)
}

pub(super) enum AudioSelection {
    All,
    Physical,
    PrimaryBus(usize),
}

impl AudioSelection {
    pub(super) fn arrangement(tracks: &[Value], settings: &Settings) -> Self {
        if settings.multi_audio_routes {
            return Self::All;
        }
        match tracks
            .iter()
            .enumerate()
            .find(|(_, track)| armed_audio(track))
        {
            Some((index, track)) if !physical_input(track) => Self::PrimaryBus(index),
            _ => Self::Physical,
        }
    }

    pub(super) fn includes(&self, index: usize, track: &Value) -> bool {
        match self {
            Self::All => true,
            Self::Physical => physical_input(track),
            Self::PrimaryBus(primary) => index == *primary,
        }
    }
}

pub(super) fn has_armed_hardware(session: &ProjectSession, settings: &Settings) -> bool {
    let tracks = crate::song::array(&session.document().manifest()["tracks"]);
    let selection = AudioSelection::arrangement(tracks, settings);
    tracks.iter().enumerate().any(|(index, track)| {
        armed_audio(track)
            && selection.includes(index, track)
            && physical_input(track)
            && hardware_channels(track).is_ok_and(|(first, width)| {
                channels_enabled(&settings.disabled_inputs, first, width)
            })
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AudioSource {
    Physical(u16, u8),
    Bus(NodeId),
}

impl AudioSource {
    fn route(self, track: usize, settings: &Settings) -> AudioRoute {
        let (channels, source) = match self {
            Self::Physical(_, width) => (
                u16::from(width),
                Source::Physical {
                    input_frames: settings.delay_in,
                    output_frames: settings.delay_out,
                },
            ),
            Self::Bus(_) => (2, Source::Internal),
        };
        AudioRoute {
            track,
            channels,
            source,
        }
    }
}

pub(super) fn audio_source(
    track: &Value,
    destination: usize,
    track_count: usize,
) -> Result<AudioSource, &'static str> {
    let input = &track["recordInput"];
    if physical_input(track) {
        return hardware_channels(track).map(|(first, width)| AudioSource::Physical(first, width));
    }
    match input.as_i64() {
        Some(-1) => Ok(AudioSource::Bus(NodeId::Master)),
        Some(source) if source >= 2 => {
            let index =
                usize::try_from(source - 2).map_err(|_| "The recording source is unavailable.")?;
            if index == destination {
                return Err("A track cannot record its own output.");
            }
            if index >= track_count {
                return Err("The recording source track is unavailable.");
            }
            Ok(AudioSource::Bus(NodeId::Track(index)))
        }
        _ => Err("The recording source is invalid."),
    }
}

pub(super) fn arrangement_bus(
    session: &ProjectSession,
    settings: &Settings,
) -> Result<Option<NodeId>, &'static str> {
    let manifest = session.document().manifest();
    let tracks = manifest["tracks"]
        .as_array()
        .ok_or("The project does not contain a track list.")?;
    let selection = AudioSelection::arrangement(tracks, settings);
    let mut bus = None;
    for (index, track) in tracks.iter().enumerate() {
        if armed_audio(track)
            && selection.includes(index, track)
            && let AudioSource::Bus(source) = audio_source(track, index, tracks.len())?
        {
            if bus.is_some_and(|armed| armed != source) {
                return Err("A take can record only one distinct internal bus.");
            }
            bus = Some(source);
        }
    }
    if bus.is_some()
        && manifest["transport"]["loopOn"] == true
        && (settings.punch_enabled || settings.loop_enabled)
    {
        return Err("Turn off the project loop to use Punch or Loop takes with an internal bus.");
    }
    Ok(bus)
}

/// Valid track-to-track MIDI input source indices for MIDI track `index`
/// (matching `crates/engine/src/prepare.rs` and Nota ea4778c2 render/RenderMidiAndSynth.cpp 845).
pub(super) fn track_midi_sources(tracks: &[Value], index: usize) -> Vec<usize> {
    let Some(track) = tracks.get(index) else {
        return Vec::new();
    };
    if track["type"].as_i64().unwrap_or_default() != 1 {
        return Vec::new();
    }
    let raw: Vec<i64> = if let Some(arr) = track["midiFromTracks"].as_array() {
        arr.iter().filter_map(Value::as_i64).collect()
    } else if let Some(single) = track["midiFrom"].as_i64() {
        vec![single]
    } else {
        Vec::new()
    };
    let mut sources: Vec<usize> = raw
        .into_iter()
        .filter_map(|id| usize::try_from(id).ok())
        .filter(|&src| src < tracks.len())
        .collect();
    sources.sort_unstable();
    sources.dedup();
    if sources.len() > 8
        || sources
            .iter()
            .any(|&src| src == index || tracks[src]["type"].as_i64() != Some(1))
    {
        return Vec::new();
    }
    sources
}

/// Whether any armed MIDI track in the session routes MIDI In from another track.
pub(super) fn has_routed_midi(session: &ProjectSession) -> bool {
    let tracks = session.document().manifest()["tracks"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    tracks.iter().enumerate().any(|(index, track)| {
        track["armed"] == true
            && track["type"].as_i64() == Some(1)
            && !track_midi_sources(tracks, index).is_empty()
    })
}

/// The internal bus that a Session audio slot records, if its track routes from a bus
/// (Nota ea4778c2 recording/EngineRecording.cpp 467).
pub(super) fn slot_bus(
    session: &ProjectSession,
    track_index: usize,
) -> Result<Option<NodeId>, &'static str> {
    let tracks = session.document().manifest()["tracks"]
        .as_array()
        .ok_or("The project does not contain a track list.")?;
    let Some(track) = tracks.get(track_index) else {
        return Err("The recording target track is unavailable.");
    };
    if track["type"].as_i64().unwrap_or_default() != 0 {
        return Ok(None);
    }
    match audio_source(track, track_index, tracks.len())? {
        AudioSource::Bus(node) => Ok(Some(node)),
        AudioSource::Physical(..) => Ok(None),
    }
}

pub(crate) fn hardware_channels(track: &Value) -> Result<(u16, u8), &'static str> {
    if track["recordInput"].as_i64().unwrap_or_default() != 0 {
        return Err("Session slot audio recording requires a physical input.");
    }
    let (legacy_first, legacy_width) = match track["inputChannels"].as_i64() {
        Some(1) => (1, 1),
        Some(2) => (2, 1),
        _ => (1, 2),
    };
    let first = track["inputFirst"].as_u64().unwrap_or(legacy_first);
    let width = track["inputWidth"].as_u64().unwrap_or(legacy_width);
    let first = first
        .checked_sub(1)
        .and_then(|first| u16::try_from(first).ok());
    match (first, width) {
        (Some(first), 1 | 2) => Ok((first, width as u8)),
        _ => Err("Configure a valid physical input channel or stereo pair."),
    }
}

fn input_channels(first: u16, width: u8, available: u16) -> Result<InputChannels, &'static str> {
    if !matches!(width, 1 | 2) || u32::from(first) + u32::from(width) > u32::from(available) {
        return Err("An armed audio track needs a channel within the selected device.");
    }
    Ok(if width == 1 {
        InputChannels::Mono(first)
    } else {
        InputChannels::Stereo(ChannelPair {
            left: first,
            right: first + 1,
        })
    })
}

/// The controllers that each track has an automation lane for.
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn automated_controllers(tracks: &Value) -> std::collections::BTreeSet<(usize, u8)> {
    crate::song::array(tracks)
        .iter()
        .enumerate()
        .flat_map(|(index, track)| {
            crate::song::array(&track["automation"])
                .iter()
                .filter(|lane| lane["target"].as_u64() == Some(7))
                .filter_map(move |lane| {
                    let controller = lane["paramIndex"].as_u64()?;
                    Some((index, u8::try_from(controller).ok()?))
                })
        })
        .collect()
}

fn range(
    tempo: &TempoMap,
    rate: u32,
    beat: f64,
    settings: &Settings,
    transport: &Value,
) -> Result<Range, &'static str> {
    let start = tempo.beat_to_frame(beat, rate);
    if !settings.loop_enabled && !settings.punch_enabled && transport["loopOn"] == true {
        let begin = transport["loopStart"].as_f64().unwrap_or(0.0);
        let end = transport["loopEnd"].as_f64().unwrap_or(4.0);
        if end > begin && beat < end {
            let loop_start = tempo.beat_to_frame(begin, rate);
            let loop_end = tempo.beat_to_frame(end, rate);
            let step = loop_end.saturating_sub(loop_start);
            if step == 0 {
                return Err("Loop length must cover at least one sample.");
            }
            // Nota loop punch maps audio into the loop before its first write. MIDI follows the playhead.
            let local = begin + (beat - begin).rem_euclid(end - begin);
            let offset = tempo.beat_to_frame(local, rate).saturating_sub(loop_start) % step;
            if start < loop_end {
                return Ok(Range {
                    start,
                    punch_in: None,
                    punch_out: None,
                    loop_frames: Some(step),
                    project_loop: Some(ProjectLoop {
                        start_frame: loop_start,
                        audio_first_frame: loop_start + offset,
                    }),
                });
            }
        }
    }
    let (punch_in, punch_out) = if settings.punch_enabled {
        let first = tempo.beat_to_frame(beat + settings.punch_in, rate);
        let last = tempo.beat_to_frame(beat + settings.punch_out, rate);
        if first < start || last <= first {
            return Err("Punch out must be later than punch in.");
        }
        (Some(first), Some(last))
    } else {
        (None, None)
    };
    let loop_frames = if settings.loop_enabled {
        let loop_start = beat
            + if settings.punch_enabled {
                settings.punch_in
            } else {
                0.0
            };
        let end = tempo.beat_to_frame(loop_start + settings.loop_beats, rate);
        let length = end.saturating_sub(punch_in.unwrap_or(start));
        if length == 0 {
            return Err("Loop length must cover at least one sample.");
        }
        Some(length)
    } else {
        None
    };
    Ok(Range {
        start,
        punch_in,
        punch_out,
        loop_frames,
        project_loop: None,
    })
}

#[cfg(test)]
fn open(
    root: &Path,
    config: RecordingConfig,
    manual_bpm: Option<f64>,
) -> Result<(ndms_recording::CaptureStream, Recorder), String> {
    create_journal_root(root)?;
    ndms_recording::open_with_manual_tempo(root, config, manual_bpm)
        .map_err(|error| error.to_string())
}

/// Open the journal of a Session take that `Capture::place_slot` places later.
fn open_slot_take(
    root: &Path,
    config: RecordingConfig,
    manual_bpm: Option<f64>,
) -> Result<(ndms_recording::CaptureStream, Recorder, Placement), String> {
    create_journal_root(root)?;
    let span = Arc::new(OnceLock::new());
    let placed = Arc::clone(&span);
    let (stream, recorder) = ndms_recording::open_held_take(
        root,
        RecordingConfig {
            start_frame: 0,
            punch_in: None,
            punch_out: None,
            ..config
        },
        manual_bpm,
        move || placed.get().copied().map(Ok),
    )
    .map_err(|error| error.to_string())?;
    let placement = Placement {
        span,
        #[cfg(test)]
        synthetic: None,
    };
    Ok((stream, recorder, placement))
}

fn create_journal_root(root: &Path) -> Result<(), String> {
    let mut directory = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.recursive(true).create(root).map_err(|error| {
        format!(
            "Could not create recording journal folder {}. {error}",
            root.display()
        )
    })
}

#[derive(Default)]
pub(super) struct CaptureReport {
    pub(super) device_lost: u64,
    pub(super) bus_dropped: u64,
    pub(super) problem: Option<String>,
    pub(super) parameter_recovery_note: Option<String>,
    pub(super) monitor_note: Option<String>,
    /// Why the take goes on without the input device, or which tracks it never reached.
    pub(super) input_note: Option<String>,
    pub(super) disabled_tracks: usize,
    pub(super) unavailable_tracks: usize,
    pub(super) skipped_audio_tracks: usize,
    pub(super) monitor_dropped: u64,
    pub(super) count_in_cancelled: bool,
    pub(super) rolling_cancelled: bool,
}

impl CaptureReport {
    /// Whether the take lands by itself. Input that was lost on the way plays as silence, as in
    /// Nota ea4778c2 (recording/EngineRecording.cpp 351-358), and the journal is kept. A take
    /// that no input reached would only punch a hole into the song.
    fn can_apply(&self, take: &ndms_recording::Recording) -> bool {
        let takes = take.takes();
        self.problem.is_none()
            && self.parameter_recovery_note.is_none()
            && take.parameter_recovery_issue().is_none()
            && !self.count_in_cancelled
            && !self.rolling_cancelled
            && !takes.is_empty()
            && (takes[0].audio.is_empty()
                || takes.iter().any(|take| {
                    (take.audio.iter()).any(|lane| lane.missing_frames < take.frame_count)
                }))
    }

    pub(super) fn lossless(&self, take: &ndms_recording::Recording) -> bool {
        let stats = take.stats();
        self.problem.is_none()
            && self.bus_dropped == 0
            && self.device_lost == 0
            && stats.dropped_audio_frames == 0
            && stats.dropped_session_events == 0
            && self.parameter_recovery_note.is_none()
            && take.parameter_recovery_issue().is_none()
            && take
                .takes()
                .iter()
                .flat_map(|pass| &pass.audio)
                .all(|audio| audio.missing_frames == 0)
    }
}

pub(super) struct Capture {
    origin: Origin,
    recorder: Recorder,
    input: Option<Input>,
    bus: Option<BusInput>,
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    midi: Option<midi::Source>,
    rate: u32,
    span: Range,
    parameter_tempo: Option<TempoMap>,
    parameter_writes: BTreeMap<usize, Vec<Write>>,
    /// The undo and redo steps that are older than the automation written last.
    automation_history: Option<(usize, usize)>,
    pub(super) parameter_lap: Option<ParameterPosition>,
    arrangement_beat: Option<f64>,
    count_in: Option<ArrangementCountIn>,
    count_in_waiting: bool,
    rolling: Option<RollingTake>,
    delay: u64,
    now: u64,
    stop: Option<(u64, Instant)>,
    report: CaptureReport,
    session: Option<Session>,
    monitoring: bool,
    tempo: live_tempo::LiveTempo,
    edits: live_edit::LiveEdits,
    placement: Option<Placement>,
}

/// Where a Session take starts. Its inputs open first. Playback then picks the launch frame,
/// so an input that opens slowly moves the take to a later quantum.
struct Placement {
    span: Arc<OnceLock<Range>>,
    #[cfg(test)]
    synthetic: Option<SyntheticSlot>,
}

/// Input that a test plays into a Session take once it is placed.
#[cfg(test)]
struct SyntheticSlot {
    stream: ndms_recording::CaptureStream,
    track: usize,
    /// The first hardware channel of an audio take.
    audio: Option<u16>,
}

#[cfg(test)]
impl SyntheticSlot {
    /// Play one frame from before the start and then the take. Returns the frame after it.
    fn play(&mut self, generation: u64, span: Range) -> u64 {
        let start = span.punch_in.expect("a Session take has a start");
        let early = (span.start < start).then(|| start - 1);
        if let Some(first) = self.audio {
            let input = &mut self.stream.audio[0];
            if let Some(early) = early {
                input.push(generation, early, &[[0.9; 2]]);
            }
            let sample = if first == 0 { 0.25 } else { -0.5 };
            let frames = [[sample; 2]; 2_048];
            assert_eq!(input.push(generation, start, &frames), frames.len());
            return start + frames.len() as u64;
        }
        let pitch = if start == 0 { 61 } else { 73 };
        let event = ndms_midi::MidiEvent {
            track: self.track,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: ndms_midi::MidiEventKind::NoteOn {
                note_id: 1,
                pitch,
                velocity: ndms_midi::normalized_velocity(90),
            },
        };
        let input = &mut self.stream.midi;
        if let Some(early) = early {
            input.push(generation, early, &[event]);
        }
        let after_retry = start != 0;
        let cc = |controller| ndms_midi::MidiEvent {
            frame_offset: 240,
            kind: ndms_midi::MidiEventKind::ControlChange {
                controller,
                value: if after_retry { 127 } else { 32 },
            },
            ..event
        };
        let pressure = ndms_midi::MidiEvent {
            frame_offset: 120,
            kind: ndms_midi::MidiEventKind::Expression {
                note_id: 1,
                pitch,
                dimension: ndms_midi::ExpressionDimension::Pressure,
                value: if after_retry { 0.75 } else { 0.25 },
            },
            ..event
        };
        let events = [event, pressure, cc(11), cc(1)];
        assert_eq!(input.push(generation, start + 120, &events), events.len());
        start + 1_024
    }
}

fn slot_span(plan: &SessionTakePlan) -> Range {
    Range {
        start: plan.capture_frame,
        punch_in: Some(plan.start_frame + plan.count_in_frames),
        punch_out: plan.stop_frame.map(|end| end + plan.count_in_frames),
        loop_frames: None,
        project_loop: None,
    }
}

#[derive(Clone, Copy)]
pub(super) struct ParameterPosition {
    pub(super) stamp: Stamp,
    pub(super) index: usize,
    pub(super) frame: u64,
    pub(super) beat: f64,
    pub(super) next_beat: f64,
    pub(super) start_beat: f64,
    pub(super) end_beat: f64,
    pub(super) next_frame: u64,
}

struct RollingTake {
    timing: Arc<RollingTiming>,
    bus_routes: Vec<ndms_recording::AudioInput>,
    pending_loop_mode: Option<(u64, bool)>,
    /// The callback has reported playback, so a later silence means the transport stopped.
    heard: bool,
}

impl Drop for RollingTake {
    fn drop(&mut self) {
        self.timing.plan.clock.cancel_rolling();
    }
}

struct RollingTiming {
    plan: ArrangementRolling,
    tempo: TempoMap,
    settings: Settings,
    transport: Value,
}

impl RollingTiming {
    fn boundary(&self) -> Option<Result<(f64, Range), &'static str>> {
        let anchor = self.plan.clock.rolling_anchor()?;
        let beat = self.tempo.frame_to_beat(anchor.frame, self.plan.rate);
        Some(
            range(
                &self.tempo,
                self.plan.rate,
                beat,
                &self.settings,
                &self.transport,
            )
            .map(|mut span| {
                span.start = anchor.frame;
                (beat, span)
            }),
        )
    }
}

struct BusInput {
    capture: BusCapture,
    routes: Vec<ndms_recording::AudioInput>,
    next_frame: u64,
    /// Rolling Session slot bus takes anchor `next_frame` on the callback block that writes sample 0.
    anchor: Option<(ndms_io::RecordingClock, u64, u64)>,
}

impl BusInput {
    fn resolve_anchor(&mut self, current_looped_frames: Option<u64>) -> bool {
        let Some((clock, base_looped, capture_frame)) = &self.anchor else {
            return true;
        };
        let Some(anchor) = clock.rolling_anchor() else {
            return false;
        };
        let mut frame = anchor.frame.saturating_add(*base_looped);
        if frame < *capture_frame
            && let Some(looped) = current_looped_frames
        {
            frame = anchor.frame.saturating_add(looped);
        }
        self.next_frame = frame;
        self.anchor = None;
        true
    }

    fn end_frame(&self) -> u64 {
        if self.anchor.is_some() {
            return self.next_frame;
        }
        self.next_frame + self.capture.available_frames() as u64
    }

    /// Where the recorded track was deleted. Only silence follows.
    fn source_end(&self) -> Option<u64> {
        let silent = self.capture.silent_frames();
        (silent != 0).then(|| self.end_frame() - silent)
    }

    fn pump(&mut self, generation: u64, min_frame: Option<u64>, placed: bool) {
        if !self.resolve_anchor(None) {
            return;
        }
        let mut samples = [[0.0; 2]; 1024];
        if let Some(punch_in) = min_frame {
            while self.next_frame < punch_in && self.capture.available_frames() != 0 {
                let skip = (punch_in - self.next_frame).min(samples.len() as u64) as usize;
                let (dropped, count) = self.capture.read_run(&mut samples[..skip]);
                self.next_frame += (dropped + count) as u64;
                if dropped == 0 && count == 0 {
                    break;
                }
            }
        }
        if !placed {
            return;
        }
        while self.capture.available_frames() != 0 {
            let writable = self
                .routes
                .iter()
                .map(|route| route.available_frames())
                .min()
                .unwrap_or(0);
            let capacity = writable.min(samples.len());
            let (dropped, count) = self.capture.read_run(&mut samples[..capacity]);
            self.next_frame += dropped as u64;
            if count != 0 {
                for route in &mut self.routes {
                    route.push(generation, self.next_frame, &samples[..count]);
                }
                self.next_frame += count as u64;
            }
            if dropped == 0 && count == 0 {
                break;
            }
        }
    }
}

pub(super) struct SlotBus {
    pub(super) rate: u32,
    pub(super) capture: BusCapture,
    pub(super) rolling: Option<ndms_io::RecordingClock>,
}

pub(super) enum Target {
    Arrangement {
        beat: f64,
        bus: Option<(u32, BusCapture)>,
        count_in: Option<ArrangementCountIn>,
    },
    Rolling {
        plan: ArrangementRolling,
        bus: bool,
    },
    Performance(ArrangementRolling),
    Slot(
        SessionTakePlan,
        Option<ndms_io::RecordingClock>,
        Option<SlotBus>,
    ),
}

struct Session {
    sink: ndms_recording::SessionInput,
    stamp: GraphStamp,
    initial_loss: u64,
    last_sequence: Option<u64>,
    waiting_for_snapshot: bool,
    incomplete: bool,
    pass: Option<ndms_realtime::SessionPass>,
    frame: u64,
    armed_audio: Vec<usize>,
    active: BTreeMap<usize, (usize, u64, Option<ndms_midi::SlotCapture>)>,
    played: Vec<PlayedSlot>,
    clock: Vec<SessionTempoAnchor>,
    wraps: Vec<SessionWrap>,
    /// Take frames ahead of the graph position since a wrap or a tempo edit, modulo 2^64.
    offset: u64,
}

#[derive(Clone, Copy)]
struct PlayedSlot {
    track: usize,
    scene: usize,
    frames: (u64, u64),
    capture: Option<ndms_midi::SlotCapture>,
}

impl Session {
    fn new(sink: ndms_recording::SessionInput, origin: Stamp, frame: u64) -> Self {
        Self {
            sink,
            stamp: GraphStamp {
                generation: origin.generation,
                revision: origin.revision,
            },
            initial_loss: 0,
            last_sequence: None,
            waiting_for_snapshot: false,
            incomplete: false,
            pass: None,
            frame,
            armed_audio: Vec::new(),
            active: BTreeMap::new(),
            played: Vec::new(),
            clock: Vec::new(),
            wraps: Vec::new(),
            offset: 0,
        }
    }

    fn invalidate(&mut self) {
        self.incomplete = true;
        self.sink.invalidate();
    }

    fn transition(&mut self, change: ndms_engine::SessionTransition) {
        if self.armed_audio.contains(&change.track) {
            return;
        }
        if let Some((scene, start, capture)) = self.active.remove(&change.track)
            && change.frame > start
        {
            self.played.push(PlayedSlot {
                track: change.track,
                scene,
                frames: (start, change.frame),
                capture,
            });
        }
        if change.started {
            self.active
                .insert(change.track, (change.scene, change.frame, change.capture));
        }
    }
}

fn without_input(error: &str) -> String {
    format!(
        "Audio tracks are not recorded. {}. MIDI is.",
        error.trim_end_matches('.')
    )
}

fn use_output_clock(input: u32, output: u32, frames: i64, bus: bool) -> Result<bool, String> {
    if input == output {
        Ok(true)
    } else if frames == 0 && !bus {
        // Without pre-roll or a bus the physical input can record on its own clock.
        Ok(false)
    } else {
        Err(
            "Arrangement count-in requires the input and output to use the same sample rate."
                .into(),
        )
    }
}

impl Capture {
    pub(super) fn start(
        root: &Path,
        origin: Origin,
        session: &ProjectSession,
        settings: &Settings,
        monitor_rate: Option<u32>,
        target: Target,
    ) -> Result<(Self, Option<Vec<OutputMonitor>>), String> {
        let performance = matches!(target, Target::Performance(_));
        let (beat, slot, bus, slot_bus_rolling, count_in, clock, rolling, rolling_bus) =
            match target {
                Target::Arrangement {
                    beat,
                    bus,
                    count_in,
                } => (beat, None, bus, None, count_in, None, None, false),
                Target::Rolling { plan, bus } => {
                    let clock = Some(plan.clock.clone());
                    (0.0, None, None, None, None, clock, Some(plan), bus)
                }
                Target::Performance(plan) => (0.0, None, None, None, None, None, Some(plan), false),
                Target::Slot(plan, clock, slot_bus) => {
                    let (bus, rolling_clock) = match slot_bus {
                        Some(slot_bus) => {
                            (Some((slot_bus.rate, slot_bus.capture)), slot_bus.rolling)
                        }
                        None => (None, None),
                    };
                    (
                        plan.start_beat,
                        Some(plan),
                        bus,
                        rolling_clock,
                        None,
                        clock,
                        None,
                        false,
                    )
                }
            };
        let tracks = session.document().manifest()["tracks"]
            .as_array()
            .ok_or("The project does not contain a track list.")?;
        let selection = if slot.is_some() {
            AudioSelection::All
        } else {
            AudioSelection::arrangement(tracks, settings)
        };
        let mut selected_audio = Vec::new();
        let mut disabled_tracks = 0;
        let mut skipped_audio_tracks = 0;
        let mut bus_tracks = Vec::new();
        let mut midi_routes = Vec::new();
        let mut midi_masks = std::collections::BTreeMap::<i32, Vec<(usize, u16)>>::new();
        let mut pad_masks = Vec::new();
        let mut virtual_masks = Vec::new();
        let mut routed_tracks = Vec::new();
        let mut armed_midi = false;
        for (index, track) in tracks.iter().enumerate() {
            if performance
                || track["armed"].as_bool() != Some(true)
                || slot.is_some_and(|plan| plan.track_index != index)
            {
                continue;
            }
            match track["type"].as_i64().unwrap_or_default() {
                0 => {
                    let source = if slot.is_some() || selection.includes(index, track) {
                        audio_source(track, index, tracks.len())?
                    } else {
                        skipped_audio_tracks += 1;
                        continue;
                    };
                    match source {
                        AudioSource::Physical(first, width) => {
                            if channels_enabled(&settings.disabled_inputs, first, width) {
                                selected_audio.push((index, (first, width)));
                            } else {
                                disabled_tracks += 1;
                            }
                        }
                        AudioSource::Bus(_) => bus_tracks.push((index, source)),
                    }
                }
                1 => {
                    armed_midi = true;
                    let input = ndms_session::MidiInputRouting::from_track(track);
                    let ports = physical_midi_routes(&input, settings, slot.is_some());
                    let physical = !ports.is_empty();
                    for (id, mask) in ports {
                        midi_masks.entry(id).or_default().push((index, mask));
                    }
                    let channels = input.channels_for(None);
                    if channels != 0 {
                        // MidiInputFilter.h:33: All-Inputs accepts non-hardware inputs regardless
                        // of channel mask.
                        virtual_masks.push((index, u16::MAX));
                        if settings.gamepad {
                            pad_masks.push((index, 1));
                        }
                    } else if physical {
                        // RenderLiveMidi.cpp:722-727: Remote still records on port-filtered tracks
                        // while keyboard (mask 0) does not.
                        virtual_masks.push((index, 0));
                    }
                    let routed = track_midi_sources(tracks, index);
                    let has_routed = !routed.is_empty();
                    if has_routed {
                        routed_tracks.push((index, routed));
                    }
                    if physical || channels != 0 || has_routed {
                        midi_routes.push(MidiRoute {
                            track: index,
                            mode: if settings.midi_replace {
                                MidiMode::Replace
                            } else {
                                MidiMode::Overdub
                            },
                        });
                    }
                }
                _ => return Err("Only audio and MIDI tracks can be recorded.".into()),
            }
        }
        if (bus.is_some() || rolling_bus) == bus_tracks.is_empty() {
            return Err("The internal recording source has no matching output tap.".into());
        }
        if !performance
            && selected_audio.is_empty()
            && bus_tracks.is_empty()
            && midi_routes.is_empty()
        {
            return Err(if armed_midi {
                "No armed MIDI track matches the selected MIDI source and channel.".into()
            } else if disabled_tracks != 0 {
                "All armed audio inputs are switched off.".into()
            } else {
                "Arm at least one audio or MIDI track.".into()
            });
        }
        // Nota ea4778c2 records its MIDI lanes when the audio input cannot start
        // (recording/EngineRecording.cpp 100 and 163).
        let goes_on_without_input = !midi_routes.is_empty();
        let mut input_note = None;
        let device = if selected_audio.is_empty() {
            None
        } else {
            match settings.input_device() {
                Err(error) if goes_on_without_input => {
                    input_note = Some(without_input(&error));
                    selected_audio.clear();
                    None
                }
                device => Some(device?),
            }
        };
        let mut mappings = Vec::with_capacity(selected_audio.len());
        let requested = selected_audio.len();
        if let Some(device) = &device {
            selected_audio.retain(|&(_, (first, width))| {
                let Ok(channels) = input_channels(first, width, device.config().channels) else {
                    return false;
                };
                if !device.accepts(channels) {
                    return false;
                }
                mappings.push(channels);
                true
            });
        }
        let unavailable_tracks = requested - mappings.len();
        if unavailable_tracks != 0
            && mappings.is_empty()
            && bus_tracks.is_empty()
            && midi_routes.is_empty()
        {
            return Err("No armed input is available on the selected device.".into());
        }
        let device = device.filter(|_| !mappings.is_empty());
        let rate = device.as_ref().map_or_else(
            || {
                bus.as_ref().map_or_else(
                    || {
                        slot.map_or_else(
                            || {
                                rolling.as_ref().map_or_else(
                                    || count_in.as_ref().map_or(48_000, |plan| plan.rate),
                                    |plan| plan.rate,
                                )
                            },
                            |plan| plan.rate,
                        )
                    },
                    |(rate, _)| *rate,
                )
            },
            |device| device.config().sample_rate,
        );
        let count_in = match count_in {
            Some(plan) if use_output_clock(rate, plan.rate, plan.frames, bus.is_some())? => {
                Some(plan)
            }
            _ => None,
        };
        let clock = count_in.as_ref().map(|plan| plan.clock.clone()).or(clock);
        if rolling.as_ref().is_some_and(|plan| rate != plan.rate) {
            return Err("Arrangement playback and the input must use the same sample rate.".into());
        }
        if slot.is_some_and(|plan| rate != plan.rate) {
            return Err("The Session input and playback must use the same sample rate.".into());
        }
        if bus
            .as_ref()
            .is_some_and(|(output_rate, _)| rate != *output_rate)
        {
            return Err(
                "The physical input and internal bus must use the same sample rate.".into(),
            );
        }
        let monitors: Vec<_> = selected_audio
            .iter()
            .filter(|(index, _)| settings.input_port.is_none() && tracks[*index]["monitor"] == true)
            .filter_map(|&(index, (first_channel, width))| {
                Some(HardwareMonitorRoute {
                    track_id: session.track_id(index)?.into(),
                    first_channel,
                    width,
                })
            })
            .collect();
        let monitor_note = (!monitors.is_empty() && monitor_rate.is_none())
            .then(|| "Monitoring needs a connected output.".into());
        let tempo = session
            .playback_tempo()
            .map_err(|error| error.to_string())?;
        let span = if rolling.is_some() {
            Range {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
            }
        } else if let Some(plan) = &slot {
            slot_span(plan)
        } else {
            range(
                &tempo,
                rate,
                beat,
                settings,
                &session.document().manifest()["transport"],
            )?
        };
        let delay = if device.is_some() {
            u64::from(settings.delay_in) + u64::from(settings.delay_out)
        } else {
            0
        };
        let generation = origin.stamp.generation;
        let audio = selected_audio
            .into_iter()
            .map(|(track, (first, width))| (track, AudioSource::Physical(first, width)))
            .chain(bus_tracks)
            .map(|(track, source)| source.route(track, settings))
            .collect::<Vec<_>>();
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        if !midi_routes.is_empty() {
            return Err("Native MIDI recording is unavailable on this platform.".into());
        }
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let midi_plan = if midi_routes.is_empty() {
            None
        } else {
            Some(midi::Plan {
                rolling_since: rolling.as_ref().and_then(|plan| plan.playing_since),
                ports: midi_masks.into_iter().collect(),
                mpe: settings.midi_mpe,
                gamepad_tracks: pad_masks,
                virtual_tracks: virtual_masks,
                routed_tracks,
                automated: automated_controllers(&session.document().manifest()["tracks"]),
            })
        };
        let config = RecordingConfig {
            generation,
            sample_rate: rate,
            start_frame: span.start,
            punch_in: span.punch_in,
            punch_out: span.punch_out,
            loop_frames: span.loop_frames,
            project_loop: span.project_loop,
            audio_queue_frames: 16_384,
            event_queue_capacity: 8_192,
            audio,
            midi: midi_routes,
            session_slots: slot.is_none(),
        };
        let armed_audio: Vec<usize> = config.audio.iter().map(|route| route.track).collect();
        let audio_lanes = armed_audio.clone();
        let parameter_tempo = (slot.is_none() && !performance).then(|| tempo.clone());
        let mut placement = None;
        let (mut stream, recorder, mut rolling) = if let Some(plan) = rolling {
            let timing = Arc::new(RollingTiming {
                plan,
                tempo,
                settings: if performance {
                    Settings::default()
                } else {
                    settings.clone()
                },
                transport: session.document().manifest()["transport"].clone(),
            });
            let clock = Arc::clone(&timing);
            create_journal_root(root)?;
            let (stream, recorder) = ndms_recording::open_arrangement_with_midi_previews(
                root,
                config,
                origin.manual_bpm,
                Some(Box::new(move || {
                    clock.boundary().map(|boundary| {
                        boundary.map(|(_, span)| span).map_err(RecordingError::Data)
                    })
                })),
            )
            .map_err(|error| error.to_string())?;
            (
                stream,
                recorder,
                Some(RollingTake {
                    timing,
                    bus_routes: Vec::new(),
                    pending_loop_mode: None,
                    heard: false,
                }),
            )
        } else {
            let (stream, recorder) = if slot.is_some() {
                let (stream, recorder, held) = open_slot_take(root, config, origin.manual_bpm)?;
                placement = Some(held);
                (stream, recorder)
            } else {
                create_journal_root(root)?;
                ndms_recording::open_arrangement_with_midi_previews(
                    root,
                    config,
                    origin.manual_bpm,
                    None,
                )
                .map_err(|error| error.to_string())?
            };
            (stream, recorder, None)
        };
        let bus_routes = stream.audio.split_off(mappings.len());
        let bus = if let Some(rolling) = &mut rolling {
            rolling.bus_routes = bus_routes;
            None
        } else {
            bus.map(|(_, capture)| {
                let (next_frame, anchor) = match (&slot, slot_bus_rolling) {
                    (Some(plan), Some(clock)) => (
                        span.start,
                        Some((clock, plan.looped_frames, plan.capture_frame)),
                    ),
                    (Some(_), None) => (span.punch_in.unwrap_or(span.start), None),
                    (None, _) => (span.start, None),
                };
                BusInput {
                    capture,
                    routes: bus_routes,
                    next_frame,
                    anchor,
                }
            })
        };
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let midi = midi_plan
            .map(|plan| {
                midi::Source::open(
                    plan,
                    stream.midi,
                    span.start,
                    slot.and(span.punch_in),
                    clock.clone(),
                    count_in.as_ref().map(|plan| plan.count_in().clone()),
                )
            })
            .transpose()
            .map_err(|error| {
                format!(
                    "{error}. Recovery journal: {}",
                    recorder.directory().display()
                )
            })?;
        let routes = mappings
            .into_iter()
            .zip(stream.audio)
            .map(|(channels, sink)| InputRoute { channels, sink })
            .collect();
        let audio_clock = match (&count_in, clock) {
            (Some(plan), Some(clock)) => Some(clock.after_count_in(plan.count_in().clone())),
            (_, clock) => clock,
        };
        let mut output_monitor = None;
        let input = device
            .map(|device| {
                if let Some(output_rate) = monitor_rate.filter(|_| !monitors.is_empty()) {
                    let (input, outputs) = device.start_monitored_recording(
                        generation,
                        span.start,
                        routes,
                        audio_clock,
                        (&monitors, output_rate),
                        slot.is_some(),
                    )?;
                    output_monitor = Some(outputs);
                    Ok(input)
                } else if slot.is_some() {
                    device.start_session_recording(
                        generation,
                        span.start,
                        routes,
                        None,
                        audio_clock,
                    )
                } else {
                    device.start_recording(generation, span.start, routes, None, audio_clock)
                }
            })
            .transpose();
        let input = match input {
            Err(error) if goes_on_without_input => {
                input_note = Some(without_input(&error.to_string()));
                output_monitor = None;
                None
            }
            input => input.map_err(|error| {
                format!(
                    "{error}. Recovery journal: {}",
                    recorder.directory().display()
                )
            })?,
        };
        let session = slot.is_none().then(|| {
            let mut take = Session::new(stream.session, origin.stamp, span.start);
            take.armed_audio = armed_audio;
            take
        });
        Ok((
            Self {
                origin,
                recorder,
                input,
                bus,
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                midi,
                rate,
                now: span.start,
                span,
                parameter_tempo,
                parameter_writes: BTreeMap::new(),
                automation_history: None,
                parameter_lap: None,
                arrangement_beat: (slot.is_none() && rolling.is_none()).then_some(beat),
                rolling,
                count_in_waiting: count_in.is_some(),
                count_in,
                delay,
                stop: None,
                report: CaptureReport {
                    monitor_note,
                    input_note,
                    disabled_tracks,
                    unavailable_tracks,
                    skipped_audio_tracks,
                    ..CaptureReport::default()
                },
                session,
                monitoring: false,
                tempo: Default::default(),
                edits: live_edit::LiveEdits::with_audio_lanes(audio_lanes),
                placement,
            },
            output_monitor,
        ))
    }

    #[cfg(test)]
    pub(super) fn start_session(
        root: &Path,
        origin: Origin,
        rate: u32,
        frame: u64,
        initial_loss: u64,
    ) -> Result<Self, String> {
        let stamp = GraphStamp {
            generation: origin.stamp.generation,
            revision: origin.stamp.revision,
        };
        let span = Range {
            start: frame,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        };
        let (stream, recorder) = open(
            root,
            RecordingConfig {
                generation: stamp.generation,
                sample_rate: rate,
                start_frame: frame,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
                audio_queue_frames: 0,
                event_queue_capacity: 8_192,
                audio: Vec::new(),
                midi: Vec::new(),
                session_slots: true,
            },
            origin.manual_bpm,
        )?;
        let mut session = Session::new(stream.session, origin.stamp, frame);
        session.initial_loss = initial_loss;
        Ok(Self {
            origin,
            recorder,
            input: None,
            bus: None,
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            midi: None,
            rate,
            span,
            parameter_tempo: None,
            parameter_writes: BTreeMap::new(),
            automation_history: None,
            parameter_lap: None,
            arrangement_beat: None,
            count_in: None,
            count_in_waiting: false,
            rolling: None,
            delay: 0,
            now: frame,
            stop: None,
            report: CaptureReport::default(),
            session: Some(session),
            monitoring: false,
            tempo: Default::default(),
            edits: Default::default(),
            placement: None,
        })
    }

    #[cfg(test)]
    pub(super) fn synthetic_midi_preview(
        root: &Path,
        session: &ProjectSession,
        span: Range,
        tracks: &[usize],
        arrangement: bool,
    ) -> (Self, ndms_recording::MidiInput) {
        let (capture, midi, _) =
            Self::synthetic_preview(root, session, span, tracks, &[], arrangement);
        (capture, midi)
    }

    /// Arrangement audio lanes, each with a track index and its channel count.
    #[cfg(test)]
    pub(super) fn synthetic_audio_preview(
        root: &Path,
        session: &ProjectSession,
        span: Range,
        lanes: &[(usize, u16)],
    ) -> (Self, Vec<ndms_recording::AudioInput>) {
        let (capture, _, audio) = Self::synthetic_preview(root, session, span, &[], lanes, true);
        (capture, audio)
    }

    #[cfg(test)]
    fn synthetic_preview(
        root: &Path,
        session: &ProjectSession,
        span: Range,
        tracks: &[usize],
        lanes: &[(usize, u16)],
        arrangement: bool,
    ) -> (
        Self,
        ndms_recording::MidiInput,
        Vec<ndms_recording::AudioInput>,
    ) {
        let origin = Origin::from_session(session);
        let rate = 48_000;
        let config = RecordingConfig {
            generation: origin.stamp.generation,
            sample_rate: rate,
            start_frame: span.start,
            punch_in: span.punch_in,
            punch_out: span.punch_out,
            loop_frames: span.loop_frames,
            project_loop: span.project_loop,
            audio_queue_frames: 16_384,
            event_queue_capacity: 16,
            audio: lanes
                .iter()
                .map(|&(track, channels)| AudioRoute {
                    track,
                    channels,
                    source: Source::Internal,
                })
                .collect(),
            midi: tracks
                .iter()
                .map(|&track| MidiRoute {
                    track,
                    mode: MidiMode::Overdub,
                })
                .collect(),
            session_slots: arrangement,
        };
        let (stream, recorder) = if arrangement {
            ndms_recording::open_arrangement_with_midi_previews(
                root,
                config,
                origin.manual_bpm,
                None,
            )
        } else {
            ndms_recording::open_with_take_preview(root, config, origin.manual_bpm)
        }
        .unwrap();
        let session_capture =
            arrangement.then(|| Session::new(stream.session, origin.stamp, span.start));
        (
            Self {
                origin,
                recorder,
                input: None,
                bus: None,
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                midi: None,
                rate,
                now: span.start,
                span,
                parameter_tempo: arrangement.then(|| session.playback_tempo().unwrap()),
                parameter_writes: BTreeMap::new(),
                automation_history: None,
                parameter_lap: None,
                arrangement_beat: arrangement.then_some(0.0),
                count_in: None,
                count_in_waiting: false,
                rolling: None,
                delay: 0,
                stop: None,
                report: CaptureReport::default(),
                session: session_capture,
                monitoring: false,
                tempo: Default::default(),
                edits: Default::default(),
                placement: None,
            },
            stream.midi,
            stream.audio,
        )
    }

    /// Block until the journal holds what has been captured. A stepped clock can outrun it.
    #[cfg(test)]
    pub(super) fn wait_for_journal(&self) {
        assert!(self.rolling_waiting() || self.recorder.flush());
    }

    /// Block until the writer has placed a rolling take that the callback has started.
    #[cfg(test)]
    pub(super) fn wait_for_placement(&self) {
        if let Some(rolling) = &self.rolling
            && rolling.timing.plan.clock.rolling_anchor().is_some()
        {
            self.wait_for_writer();
        }
        if self.placement.is_some() && !self.unplaced() {
            self.wait_for_writer();
        }
    }

    /// Block until everything that was captured so far has reached the journal.
    #[cfg(test)]
    pub(super) fn flush_writer(&self) {
        let _ = self.recorder.flush();
    }

    #[cfg(test)]
    fn wait_for_writer(&self) {
        // Each flush is one round of the writer, which places the take at the start of it.
        while !self.recorder.rolling_ready() && !self.recorder.writer_failed() {
            let _ = self.recorder.flush();
        }
    }

    #[cfg(test)]
    pub(super) fn preview_test_clock(&mut self, now: u64) {
        self.now = now;
    }

    /// A slot take whose input the test pushes itself.
    #[cfg(test)]
    pub(super) fn open_synthetic_slot(
        root: &Path,
        origin: Origin,
        session: &ProjectSession,
        settings: &Settings,
        target: Target,
    ) -> Result<(Self, ndms_recording::CaptureStream), String> {
        let Target::Slot(plan, _, _) = target else {
            unreachable!("synthetic Session slot");
        };
        let span = slot_span(&plan);
        let audio = plan.kind == ndms_session::SessionTakeKind::Audio;
        let source = audio
            .then(|| hardware_channels(&session.document().manifest()["tracks"][plan.track_index]))
            .transpose()?;
        let (stream, recorder) = ndms_recording::open_with_take_preview(
            root,
            RecordingConfig {
                generation: origin.stamp.generation,
                sample_rate: plan.rate,
                start_frame: span.start,
                punch_in: span.punch_in,
                punch_out: span.punch_out,
                loop_frames: None,
                project_loop: None,
                audio_queue_frames: if audio { 262_144 } else { 0 },
                event_queue_capacity: 64,
                audio: source
                    .map(|(first, width)| {
                        AudioSource::Physical(first, width).route(plan.track_index, settings)
                    })
                    .into_iter()
                    .collect(),
                midi: (!audio)
                    .then_some(MidiRoute {
                        track: plan.track_index,
                        mode: MidiMode::Overdub,
                    })
                    .into_iter()
                    .collect(),
                session_slots: false,
            },
            origin.manual_bpm,
        )
        .map_err(|error| error.to_string())?;
        let capture = Self {
            origin,
            recorder,
            input: None,
            bus: None,
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            midi: None,
            rate: plan.rate,
            now: plan.capture_frame,
            span,
            parameter_tempo: None,
            parameter_writes: BTreeMap::new(),
            automation_history: None,
            parameter_lap: None,
            arrangement_beat: None,
            count_in: None,
            count_in_waiting: false,
            rolling: None,
            delay: 0,
            stop: None,
            report: CaptureReport::default(),
            session: None,
            monitoring: false,
            tempo: Default::default(),
            edits: Default::default(),
            placement: None,
        };
        Ok((capture, stream))
    }

    #[cfg(test)]
    pub(super) fn synthetic_slot(
        root: &Path,
        origin: Origin,
        session: &ProjectSession,
        settings: &Settings,
        _: Option<u32>,
        target: Target,
    ) -> Result<(Self, Option<Vec<OutputMonitor>>), String> {
        let Target::Slot(plan, _, _) = target else {
            unreachable!("synthetic Session slot");
        };
        let span = slot_span(&plan);
        let audio = plan.kind == ndms_session::SessionTakeKind::Audio;
        let source = audio
            .then(|| hardware_channels(&session.document().manifest()["tracks"][plan.track_index]))
            .transpose()?;
        let (stream, recorder, mut placement) = open_slot_take(
            root,
            RecordingConfig {
                generation: origin.stamp.generation,
                sample_rate: plan.rate,
                start_frame: span.start,
                punch_in: span.punch_in,
                punch_out: span.punch_out,
                loop_frames: None,
                project_loop: None,
                audio_queue_frames: if audio { 262_144 } else { 0 },
                event_queue_capacity: 64,
                audio: source
                    .map(|(first, width)| {
                        AudioSource::Physical(first, width).route(plan.track_index, settings)
                    })
                    .into_iter()
                    .collect(),
                midi: (!audio)
                    .then_some(MidiRoute {
                        track: plan.track_index,
                        mode: MidiMode::Overdub,
                    })
                    .into_iter()
                    .collect(),
                session_slots: false,
            },
            origin.manual_bpm,
        )?;
        placement.synthetic = Some(SyntheticSlot {
            stream,
            track: plan.track_index,
            audio: source.map(|(first, _)| first),
        });
        Ok((
            Self {
                origin,
                recorder,
                input: None,
                bus: None,
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                midi: None,
                rate: plan.rate,
                now: plan.capture_frame,
                span,
                parameter_tempo: None,
                parameter_writes: BTreeMap::new(),
                automation_history: None,
                parameter_lap: None,
                arrangement_beat: None,
                count_in: None,
                count_in_waiting: false,
                rolling: None,
                delay: 0,
                stop: None,
                report: CaptureReport::default(),
                session: None,
                monitoring: false,
                tempo: Default::default(),
                edits: Default::default(),
                placement: Some(placement),
            },
            None,
        ))
    }

    pub(super) fn expect_session_snapshot(&mut self, pass: ndms_realtime::SessionPass) {
        if let Some(session) = &mut self.session {
            session.waiting_for_snapshot = true;
            session.pass = Some(pass);
        }
    }

    pub(super) fn is_session(&self) -> bool {
        self.session_request().is_some()
    }

    pub(super) fn session_request(&self) -> Option<ndms_realtime::SessionRequestId> {
        Some(self.session.as_ref()?.pass.as_ref()?.id())
    }

    pub(super) fn performance_only(&self) -> bool {
        !self.takes_parameters()
    }

    pub(super) fn session_clips(&self, project: &ProjectSession) -> Vec<super::SessionClipPreview> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        if self.origin.stamp != project.stamp()
            || session.waiting_for_snapshot
            || session.incomplete
            || self.report.problem.is_some()
            || self.rolling_waiting()
            || self.count_in_waiting
        {
            return Vec::new();
        }
        let Ok(tempo) = project.playback_tempo() else {
            return Vec::new();
        };
        let laps = self.laps();
        let (tempo, anchors) = self.clock(&tempo);
        let beat = |frame| SessionTempoAnchor::beat_at_frame(anchors, frame, self.rate, tempo);
        let end = self
            .stop
            .map_or(session.frame, |(frame, _)| frame.min(session.frame));
        let end = self.span.punch_out.map_or(end, |punch| punch.min(end));
        let begin = self.span.punch_in.unwrap_or(self.span.start);
        session
            .played
            .iter()
            .copied()
            .chain(
                session
                    .active
                    .iter()
                    .map(|(&track, &(scene, start, capture))| PlayedSlot {
                        track,
                        scene,
                        frames: (start, end),
                        capture,
                    }),
            )
            .filter_map(|slot| {
                let track = self.track_id(slot.track)?;
                project.track_index(track).map(|_| (track, slot))
            })
            .flat_map(|(track, slot)| {
                let (launch, stop) = slot.frames;
                let frames = launch.max(begin)..stop.min(end);
                let edited = laps.and_then(|(clock, opening)| {
                    let spans = clock.slot_spans(opening, launch, frames.clone(), slot.capture);
                    spans.ok()
                });
                let straight = laps.is_none() && session.wraps.is_empty();
                let linear = (straight && !frames.is_empty()).then(|| {
                    SessionSpan::played(
                        launch,
                        frames.clone(),
                        slot.capture,
                        beat(frames.start),
                        beat(frames.end),
                        (anchors, self.rate, tempo),
                    )
                });
                let wrapped = (laps.is_none() && !session.wraps.is_empty()).then(|| {
                    SessionWrap::spans(
                        &session.wraps,
                        launch..stop,
                        begin..end,
                        slot.capture,
                        |frame| tempo.frame_to_beat(frame, self.rate),
                    )
                });
                (linear.into_iter())
                    .chain(wrapped.into_iter().flatten())
                    .chain(edited.into_iter().flatten().map(|(span, _)| span))
                    .map(move |span| super::SessionClipPreview {
                        track,
                        scene: slot.scene,
                        span,
                    })
            })
            .collect()
    }

    pub(super) fn session_loss(&mut self, loss: Option<u64>) {
        let exclusive = self.performance_only();
        let Some(session) = &mut self.session else {
            return;
        };
        if loss.is_some_and(|loss| loss != session.initial_loss) {
            session.invalidate();
            if exclusive {
                self.report.problem = Some(
                    "Session transitions were lost. The captured arrangement is incomplete.".into(),
                );
            }
        }
    }

    pub(super) fn session_position(&mut self, clock: Option<(u32, u64)>, loss: Option<u64>) {
        let exclusive = self.performance_only();
        let stopping = self.stopping();
        self.session_loss(loss);
        let Some(session) = &mut self.session else {
            return;
        };
        match clock {
            Some((rate, frame))
                if rate == self.rate
                    && (frame >= session.frame || session.waiting_for_snapshot) =>
            {
                session.frame = frame;
                if exclusive {
                    self.now = frame;
                }
            }
            // A toolbar Stop rewinds the graph after sealing the recorded interval.
            _ if stopping => {}
            _ if !exclusive => session.invalidate(),
            _ => {
                self.report.problem.get_or_insert_with(|| {
                    "Session playback stopped or its recording clock changed.".into()
                });
            }
        }
    }

    pub(super) fn session_event(&mut self, mut event: SessionEvent) {
        match &mut event.kind {
            SessionEventKind::TakeCarried { next, .. } => self.reach_edit(*next),
            SessionEventKind::Transition(change) => change.track = self.take_track(change.track),
            _ => {}
        }
        let exclusive = self.performance_only();
        let Some(session) = &mut self.session else {
            return;
        };
        if (session.pass.is_none() || session.waiting_for_snapshot && self.count_in.is_some())
            && let SessionEventKind::TakeTempo { next, frame, clock } = event.kind
        {
            // Without a Session pass, or before it opens, the outgoing graph reports its own
            // revision. One that an earlier take left behind is not newer than this take.
            if next.generation == session.stamp.generation && next > session.stamp {
                self.take_tempo_event(next, frame, clock);
            }
            return;
        }
        if event.stamp != session.stamp || session.incomplete {
            return;
        }
        // Events queued while opening the journal precede the acknowledged capture boundary.
        if session.waiting_for_snapshot
            && matches!(event.kind, SessionEventKind::GraphReplaced { next, .. } if next == event.stamp)
        {
            return;
        }
        if session.waiting_for_snapshot
            && !matches!(event.kind, SessionEventKind::PassStarted { request, .. }
                if session.pass.as_ref().is_some_and(|pass| pass.id() == request))
            && !matches!(
                event.kind,
                SessionEventKind::Closed { .. }
                    | SessionEventKind::GraphReplaced { .. }
                    | SessionEventKind::RenderFault { .. }
            )
        {
            return;
        }
        if session
            .last_sequence
            .replace(event.sequence)
            .is_some_and(|last| last.checked_add(1) != Some(event.sequence))
        {
            session.invalidate();
            if exclusive {
                self.report.problem = Some(
                    "Session transitions were lost. The captured arrangement is incomplete.".into(),
                );
            }
            return;
        }
        let offset = session.offset;
        match event.kind {
            SessionEventKind::TakeTempo { next, frame, clock } => {
                self.take_tempo_event(next, frame, clock);
            }
            SessionEventKind::Wrapped { end, landing } => {
                let frame = end.wrapping_add(offset);
                let wrap = SessionWrap { frame, landing };
                session.offset = frame.wrapping_sub(landing);
                if self.tempo.played.is_some() {
                    // The laps of an edited loop follow from its tempo edits.
                    return;
                }
                session.wraps.push(wrap);
                if self.stop.is_none_or(|(stop, _)| frame < stop)
                    && self.span.punch_out.is_none_or(|stop| frame < stop)
                    && !session.sink.wrapped(session.stamp.generation, wrap)
                {
                    session.invalidate();
                    if exclusive {
                        self.report.problem =
                            Some("Session loop boundary could not be recorded.".into());
                    }
                }
            }
            SessionEventKind::Transition(mut change) => {
                change.frame = change.frame.wrapping_add(offset);
                if (!exclusive || change.frame >= self.span.start)
                    && self.stop.is_none_or(|(frame, _)| change.frame < frame)
                    && self.span.punch_out.is_none_or(|end| change.frame < end)
                {
                    if session.sink.change_with_capture(
                        session.stamp.generation,
                        change.frame,
                        change.track,
                        change.started.then_some(change.scene),
                        change.capture,
                    ) {
                        session.transition(change);
                    } else {
                        session.invalidate();
                        if exclusive {
                            self.report.problem =
                                Some("Session transition queue overflowed.".into());
                        }
                    }
                }
            }
            SessionEventKind::Tempo(tempo) => {
                let frame = tempo.frame.wrapping_add(offset);
                if (!exclusive || frame >= self.span.start)
                    && self.stop.is_none_or(|(stop, _)| frame < stop)
                    && self.span.punch_out.is_none_or(|end| frame < end)
                {
                    // The step goes to the Tempo lane, which plays the take on one unbroken clock.
                    // The playhead of a fixed tempo jumps instead (Transport.h 47-59).
                    let beat = SessionTempoAnchor::anchored_beat(&session.clock, frame, self.rate)
                        .or_else(|| {
                            let project = self.parameter_tempo.as_ref()?;
                            Some(project.frame_to_beat(frame, self.rate))
                        })
                        .unwrap_or_else(|| tempo.beat());
                    let bpm = tempo.bpm();
                    if session
                        .sink
                        .tempo(session.stamp.generation, frame, beat, bpm, false)
                    {
                        session
                            .clock
                            .push(SessionTempoAnchor::fixed(frame, beat, bpm));
                    } else {
                        session.invalidate();
                        if exclusive {
                            self.report.problem =
                                Some("Session tempo could not be recorded.".into());
                        }
                    }
                }
            }
            SessionEventKind::SceneClip { .. }
            | SessionEventKind::QueuedClip { .. }
            | SessionEventKind::TakeCarried { .. }
            | SessionEventKind::ActiveSlotSnapshot { .. } => {}
            SessionEventKind::PassStarted { clock, .. } => {
                if self.count_in.is_some() && self.tempo.played.is_some() {
                    // A tempo changed in the count-in can put the playhead elsewhere.
                    session.offset = self.span.start.wrapping_sub(clock.frame);
                }
                let frame = clock.frame.wrapping_add(session.offset);
                if !session.waiting_for_snapshot || (exclusive && frame < self.span.start) {
                    self.report.problem = Some("Unexpected Session recording boundary.".into());
                    return;
                }
                if exclusive {
                    self.span.start = frame;
                }
                session.waiting_for_snapshot = false;
                session.frame = frame;
                if session.sink.tempo(
                    session.stamp.generation,
                    frame,
                    clock.beat(),
                    clock.bpm(),
                    true,
                ) {
                    session
                        .clock
                        .push(SessionTempoAnchor::fixed(frame, clock.beat(), clock.bpm()));
                    if let Some(tempo) = &mut self.parameter_tempo
                        && !tempo.has_tempo_lane()
                        && tempo.bpm_at(0.0) != clock.bpm()
                    {
                        *tempo = TempoMap::constant(clock.bpm()).expect("validated Session BPM");
                    }
                } else {
                    session.invalidate();
                    if exclusive {
                        self.report.problem =
                            Some("Session opening tempo could not be recorded.".into());
                    }
                }
            }
            SessionEventKind::GraphReplaced { frame, .. } | SessionEventKind::Closed { frame } => {
                let frame = frame.wrapping_add(offset);
                self.now = self.now.max(frame);
                self.stop_at(frame.max(self.span.start));
            }
            SessionEventKind::RenderFault { frame } => {
                let frame = frame.wrapping_add(offset);
                self.report.problem = Some("Session playback stopped after a render fault.".into());
                self.now = self.now.max(frame);
                self.stop_at(frame.max(self.span.start));
            }
        }
    }

    fn take_tempo_event(
        &mut self,
        next: GraphStamp,
        frame: u64,
        clock: ndms_realtime::SessionTempo,
    ) {
        let count_in = self.count_in_change();
        if let Some(session) = &mut self.session {
            let frame = frame.wrapping_add(session.offset);
            session.offset = frame.wrapping_sub(clock.frame);
            self.reach_tempo(next, frame, clock.beat(), clock.bpm(), count_in);
        }
    }

    pub(super) fn monitor_result(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.monitoring = true,
            Err(error) => {
                self.report.monitor_note = Some(format!("Input monitoring unavailable. {error}"))
            }
        }
    }

    pub(super) fn monitoring(&self) -> bool {
        self.monitoring
    }

    /// Start the open inputs of a Session take on the frame where playback launches its slot.
    pub(super) fn place_slot(&mut self, plan: &SessionTakePlan) {
        if !self.unplaced() {
            return;
        }
        self.span = slot_span(plan);
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if let Some(midi) = &mut self.midi {
            midi.start_at(plan.start_frame + plan.count_in_frames);
        }
        self.set_placement();
    }

    fn set_placement(&mut self) {
        if let Some(placement) = &mut self.placement
            && placement.span.set(self.span).is_ok()
        {
            #[cfg(test)]
            if let Some(input) = &mut placement.synthetic {
                self.now = input.play(self.origin.stamp.generation, self.span);
            }
        }
    }

    pub(super) fn unplaced(&self) -> bool {
        self.placement
            .as_ref()
            .is_some_and(|placement| placement.span.get().is_none())
    }

    pub(super) fn before_start(&self) -> bool {
        if self.unplaced() {
            return true;
        }
        let frame = self
            .input
            .as_ref()
            .map_or(self.now, |input| input.status().next_frame);
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let frame = if self.input.is_none() {
            self.midi
                .as_ref()
                .and_then(|midi| midi.now(self.rate).ok())
                .unwrap_or(frame)
        } else {
            frame
        };
        frame < self.span.punch_in.unwrap_or(self.span.start)
    }

    pub(super) fn fail_slot(&mut self, message: &str) {
        self.report
            .problem
            .get_or_insert_with(|| message.to_owned());
        self.request_stop();
    }

    #[cfg(test)]
    pub(super) fn test_prevent_auto_apply(&mut self) {
        self.report.parameter_recovery_note = Some("Parameter recovery issue in test.".into());
    }

    pub(super) fn report(&self) -> &CaptureReport {
        &self.report
    }

    pub(super) fn directory(&self) -> &Path {
        self.recorder.directory()
    }

    pub(super) fn stats(&self) -> CaptureStats {
        self.recorder.stats()
    }

    pub(super) fn take_preview(&self) -> Option<(ndms_recording::TakePreview, u64)> {
        Some((self.recorder.take_preview()?, self.now))
    }

    pub(super) fn loop_preview_active(&self, stamp: Stamp) -> bool {
        self.origin.stamp == stamp
            && self.span.loop_frames.is_some()
            && !self.stopping()
            && !self.count_in_waiting
            && self.arrangement_beat().is_some()
    }

    /// The laps so far, their rate, and the tempo before the first edit of this take, if any.
    pub(super) fn loop_midi_replay(
        &self,
    ) -> Option<(ndms_recording::MidiReplay, u32, Option<TempoMap>)> {
        let mut replay = self.recorder.midi_replay(self.now)?;
        if let Some(landing) = &self.origin.landing {
            replay.follow_tracks(landing.clone());
        }
        let opening = self.laps().map(|(_, opening)| opening.clone());
        Some((replay, self.rate, opening))
    }

    pub(super) fn arrangement_audio_previews(
        &self,
        session: &ProjectSession,
    ) -> Vec<super::live_audio::AudioTake> {
        if self.arrangement_beat().is_none()
            || self.stopping()
            || self.count_in_waiting
            || self.awaiting_punch()
            || self.origin.stamp != session.stamp()
        {
            return Vec::new();
        }
        (self.recorder.take_previews().into_iter().flatten())
            .filter(ndms_recording::TakePreview::is_audio)
            .filter_map(|preview| {
                super::live_audio::AudioTake::new(session, preview, self.span, self.rate)
            })
            .collect()
    }

    pub(super) fn arrangement_midi_previews(
        &self,
        session: &ProjectSession,
        tempo: &TempoMap,
    ) -> Vec<super::live_midi::MidiTake> {
        use super::live_midi::MidiTake;

        if self.arrangement_beat().is_none()
            || self.stopping()
            || self.origin.stamp != session.stamp()
        {
            return Vec::new();
        }
        let Some(previews) = self.recorder.take_previews() else {
            return Vec::new();
        };
        let now = i128::from(self.now);
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let now = if self.count_in_waiting {
            self.midi
                .as_ref()
                .and_then(|midi| midi.preview_sample(self.rate))
                .unwrap_or(now)
        } else {
            now
        };
        if self.awaiting_punch() {
            return Vec::new();
        }
        let replace = self.recorder.preview_replace_start(&previews, self.now);
        previews
            .into_iter()
            .filter(|preview| !preview.is_audio())
            .filter_map(|preview| {
                let beat = |frame| self.beat_at_sample(frame, tempo);
                let track = self.project_track(session, preview.track())?;
                let part = |frame| match self.laps() {
                    Some((clock, _)) => clock.unrolled(frame),
                    None => self.span.take_frame(frame, false),
                };
                let begin = self.span.punch_in.unwrap_or(self.span.start);
                let part = (begin, self.cue(begin, tempo), part);
                let track = (session, track);
                MidiTake::arrangement(track, &preview, part, now, self.rate, beat, replace)
            })
            .collect()
    }

    pub(super) fn elapsed(&self) -> f64 {
        self.now.saturating_sub(self.span.start) as f64 / f64::from(self.rate)
    }

    pub(super) fn gamepad_start(&self) -> Option<u64> {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        return self.midi.as_ref().and_then(midi::Source::gamepad_start);
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        None
    }

    pub(super) fn disarm_midi(&mut self, track: ndms_session::TrackId) -> bool {
        let Some(_track) = self.origin.tracks.iter().position(|&own| own == track) else {
            return false;
        };
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if (self.arrangement_beat.is_some() || self.rolling())
            && let Some(midi) = &self.midi
            && midi.tracks().any(|id| id == _track)
        {
            if !self.edits.has_open_audio() && !midi.tracks().any(|id| id != _track) {
                return true;
            }
            let status = self.input.as_ref().map(Input::status);
            let generation = self.origin.stamp.generation;
            let frame = self.current_frame();
            let ready = !self.rolling() || self.recorder.rolling_ready();
            let midi = self.midi.as_mut().unwrap();
            if ready
                && let Err(problem) = midi.poll(
                    status,
                    self.rate,
                    generation,
                    None,
                    self.span.punch_in,
                    self.span.punch_out,
                )
            {
                self.report.problem.get_or_insert(problem);
            }
            midi.close_track(_track, generation, frame);
        }
        false
    }

    /// Disarm one audio track during an Arrangement take: stops the take if it is the last open
    /// lane, otherwise finalizes that lane here so it can land while the other lanes continue
    /// (Nota ea4778c2 recording/EngineRecordingInputs.cpp 62-66, EngineRecordingAudio.cpp 126-170).
    pub(super) fn disarm_audio(
        &mut self,
        track: ndms_session::TrackId,
        can_land_now: bool,
    ) -> DisarmAudio {
        if !(self.arrangement_beat.is_some() || self.rolling()) {
            return DisarmAudio::Ignored;
        }
        let Some(lane) =
            self.edits
                .audio_lanes
                .iter()
                .enumerate()
                .find_map(|(lane, &track_index)| {
                    (!self.edits.disarmed_audio.contains(&lane)
                        && self.origin.tracks.get(track_index) == Some(&track))
                    .then_some(lane)
                })
        else {
            return DisarmAudio::Ignored;
        };
        let other_audio = (0..self.edits.audio_lanes.len())
            .any(|other| other != lane && !self.edits.disarmed_audio.contains(&other));
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let other_midi = self
            .midi
            .as_ref()
            .is_some_and(|midi| midi.tracks().next().is_some());
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        let other_midi = false;
        if !other_audio && !other_midi {
            return DisarmAudio::StopTake;
        }
        let placed = !self.unplaced();
        if let Some(bus) = &mut self.bus {
            bus.pump(self.origin.stamp.generation, self.span.punch_in, placed);
            self.now = bus.end_frame();
        }
        let frame = self.current_frame();
        if !can_land_now || (self.rolling() && !self.recorder.rolling_ready()) {
            self.recorder.stop_audio_lane(lane, frame);
            return DisarmAudio::Ignored;
        }
        match self.recorder.finish_audio_lane(lane, frame) {
            Ok(mut recording) => {
                self.edits.disarmed_audio.push(lane);
                self.origin.place_tracks(&mut recording);
                if recording.takes().is_empty() {
                    DisarmAudio::Ignored
                } else {
                    DisarmAudio::Land(Box::new(recording), self.origin.manual_bpm)
                }
            }
            Err(error) => {
                self.report
                    .problem
                    .get_or_insert_with(|| format!("Could not finalize disarmed track: {error}"));
                DisarmAudio::Ignored
            }
        }
    }

    pub(super) fn has_routed_midi(&self) -> bool {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        return self.midi.as_ref().is_some_and(midi::Source::has_routed);
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        false
    }

    pub(super) fn drain_routed_midi(&mut self, playback: &mut Playback) {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            if self.rolling_waiting() || self.count_in_waiting || self.unplaced() {
                return;
            }
            let generation = self.origin.stamp.generation;
            let start_frame = self.span.start;
            let loop_frames = self.span.loop_frames;
            let punch_in = self.span.punch_in;
            let max_frame = self
                .span
                .punch_out
                .into_iter()
                .chain(self.stop.map(|(frame, _)| frame))
                .min();
            let edits = &self.edits;
            let Some(midi) = &mut self.midi else { return };
            if let Some(end) = midi.drain_routed(
                playback,
                generation,
                start_frame,
                loop_frames,
                punch_in,
                max_frame,
                |track| edits.take_track(track),
            ) && self.input.is_none()
                && self.bus.is_none()
            {
                self.now = self.now.max(end);
            }
            if playback.routed_midi_dropped() != 0 {
                self.report.problem.get_or_insert_with(|| {
                    "Routed MIDI input overflowed. Recorded notes may be incomplete.".into()
                });
            }
        }
    }

    /// Begin this take with the keys that are already down.
    pub(super) fn hold(&mut self, _presses: &[crate::held_input::Press]) {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if let Some(midi) = &mut self.midi {
            midi.hold(_presses);
        }
    }

    pub(super) fn hold_keyboard(&mut self, _presses: &[crate::held_input::Press]) {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if let Some(midi) = &mut self.midi {
            midi.hold_keyboard(_presses);
        }
    }

    pub(super) fn virtual_midi(
        &mut self,
        _host_time: u64,
        _input: crate::held_input::Input,
        _event: ndms_midi::MidiEvent,
    ) {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if let Some(midi) = &mut self.midi
            && let Err(error) = midi.virtual_midi(_host_time, _input, _event)
        {
            self.report.problem.get_or_insert(error);
        }
    }

    pub(super) fn gamepad_notes(
        &mut self,
        _sampled_at: u64,
        _notes: &[(u64, ndms_midi::MidiEventKind)],
        overrun: bool,
    ) {
        if overrun && self.gamepad_start().is_some() {
            self.report.problem.get_or_insert_with(|| {
                "Gamepad input overflowed. The recorded MIDI is incomplete.".into()
            });
        }
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if let Some(midi) = &mut self.midi
            && let Err(error) = midi.gamepad_notes(_sampled_at, _notes)
        {
            self.report.problem.get_or_insert(error);
        }
    }

    pub(super) fn stopping(&self) -> bool {
        self.stop.is_some()
    }

    pub(super) fn awaiting_punch(&self) -> bool {
        self.unplaced() || self.span.punch_in.is_some_and(|frame| self.now < frame)
    }

    fn current_frame(&self) -> u64 {
        if let Some(bus) = &self.bus {
            return bus.end_frame();
        }
        let frame = self
            .input
            .as_ref()
            .map_or(self.now, |input| input.status().next_frame);
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let frame = if self.input.is_none() {
            self.midi
                .as_ref()
                .and_then(|midi| midi.now(self.rate).ok())
                .unwrap_or(frame)
        } else {
            frame
        };
        frame
    }

    pub(super) fn takes_parameters(&self) -> bool {
        self.parameter_tempo.is_some()
    }

    pub(super) fn parameter_position(&self) -> Option<ParameterPosition> {
        let before_downbeat =
            self.count_in_waiting && self.count_in.as_ref().is_some_and(|plan| plan.frames > 0);
        if self.stopping() || before_downbeat {
            return None;
        }
        self.arrangement_beat?;
        self.parameter_position_at(self.current_frame())
    }

    pub(super) fn parameter_position_at(&self, frame: u64) -> Option<ParameterPosition> {
        self.mapped_parameter_position(frame, false)
    }

    fn mapped_parameter_position(
        &self,
        frame: u64,
        exclusive_end: bool,
    ) -> Option<ParameterPosition> {
        let tempo = self.parameter_tempo.as_ref()?;
        let take = self
            .span
            .take_frame(frame, self.input.is_some() || self.bus.is_some())?;
        if let Some(session) = &self.session
            && session.pass.is_some()
            && !tempo.has_tempo_lane()
            && (session.waiting_for_snapshot || session.incomplete)
        {
            return None;
        }
        if let Some((clock, opening)) = self.laps() {
            // The transport wraps at its own loop end inside an audio lap.
            let audio = self.input.is_some() || self.bus.is_some();
            let lap = if audio { take } else { clock.unrolled(frame)? };
            let passed = lap.frame - lap.start;
            let next_frame = frame.saturating_add(lap.remaining);
            let next_beat = clock.reached(opening, frame.saturating_add(1));
            return Some(ParameterPosition {
                stamp: self.origin.stamp,
                index: lap.index,
                frame,
                beat: if exclusive_end {
                    next_beat
                } else {
                    clock.beat(opening, frame)
                },
                next_beat,
                start_beat: clock.beat(opening, frame - passed),
                end_beat: clock.reached(opening, next_frame),
                next_frame,
            });
        }
        let (tempo, anchors) = self.clock(tempo);
        let beat = |frame| SessionTempoAnchor::beat_at_frame(anchors, frame, self.rate, tempo);
        Some(ParameterPosition {
            stamp: self.origin.stamp,
            index: take.index,
            frame,
            beat: beat(take.frame.saturating_add(u64::from(exclusive_end))),
            next_beat: beat(take.frame.saturating_add(1)),
            start_beat: beat(take.start),
            end_beat: beat(take.frame.saturating_add(take.remaining)),
            next_frame: frame.saturating_add(take.remaining),
        })
    }

    pub(super) fn parameter_end(&self) -> Option<ParameterPosition> {
        let end = self.stop.map_or(self.now, |(end, _)| end.min(self.now));
        self.mapped_parameter_position(end.checked_sub(1)?, true)
            .or(self.parameter_lap)
    }

    pub(super) fn write_parameters(&mut self, index: usize, writes: Vec<Write>) {
        if !writes.is_empty() {
            self.parameter_writes
                .entry(index)
                .or_default()
                .extend(writes);
        }
    }

    /// Automation was just written. The history below this depth is older than it.
    pub(super) fn wrote_parameters(&mut self, history: (usize, usize)) {
        self.automation_history = Some(history);
    }

    /// Whether the next undo or redo is newer than the automation of this take. An older one
    /// would restore the project from before a move that is already recorded.
    pub(super) fn keeps_automation(&self, history: (usize, usize), redo: bool) -> bool {
        self.automation_history.is_none_or(|(undone, redone)| {
            if redo {
                history.1 > redone
            } else {
                history.0 > undone
            }
        })
    }

    pub(super) fn keep_parameters(&mut self) {
        self.origin.parameters = std::mem::take(&mut self.parameter_writes);
    }

    pub(super) fn arrangement_beat(&self) -> Option<f64> {
        self.arrangement_beat
    }

    /// A take that joined running playback restarts where Play was pressed, on the beat that the
    /// current tempo gives it. Any other restarts on the beat where it started playback.
    pub(super) fn arrangement_retry_beat(&self, play_anchor: f64) -> Option<f64> {
        let beat = self.arrangement_beat?;
        Some(if self.rolling.is_some() {
            play_anchor
        } else {
            beat
        })
    }

    pub(super) fn set_loop_record_mode(&mut self, replace: bool) -> Result<(), RecordingError> {
        self.accept_rolling_boundary();
        let frame = self.current_frame();
        if let Some(rolling) = &mut self.rolling
            && !self.recorder.rolling_ready()
        {
            rolling.pending_loop_mode = Some((frame, replace));
            return Ok(());
        }
        self.flush_rolling_loop_mode()?;
        self.recorder.set_loop_record_mode(frame, replace)
    }

    fn flush_rolling_loop_mode(&mut self) -> Result<(), RecordingError> {
        if self.recorder.rolling_ready()
            && let Some((frame, replace)) = self
                .rolling
                .as_mut()
                .and_then(|rolling| rolling.pending_loop_mode.take())
        {
            self.recorder.set_loop_record_mode(frame, replace)?;
        }
        Ok(())
    }

    pub(super) fn arrangement_bus_start(&self) -> Option<(u64, f64)> {
        if self.rolling.is_some() || self.bus.is_none() && self.count_in.is_none() {
            return None;
        }
        let beat = self.arrangement_beat?;
        let frame = match self.tempo.played {
            Some(bpm) => TempoMap::constant(bpm).ok()?.beat_to_frame(beat, self.rate),
            None => self.span.start,
        };
        Some((frame, beat))
    }

    pub(super) fn owns_count_in_transport(&self) -> bool {
        self.count_in.is_some()
    }

    #[cfg(test)]
    pub(super) fn test_take_host_time(&self) -> Option<u64> {
        self.count_in.as_ref()?.clock.host_time()
    }

    /// Whether the callback has rendered the first block of this take or of its count-in.
    #[cfg(test)]
    fn test_take_has_begun(&self) -> bool {
        let clock = match (&self.rolling, &self.count_in) {
            (Some(rolling), _) => &rolling.timing.plan.clock,
            (None, Some(count_in)) => &count_in.clock,
            (None, None) => return false,
        };
        clock.host_time().is_some()
    }

    pub(super) fn count_in_waiting(&self) -> bool {
        self.count_in_waiting
    }

    pub(super) fn cancel_arrangement_count_in(&mut self, playback: &mut Playback) {
        if self.count_in_waiting
            && playback.slot_count_pending()
            && let Some((frame, beat)) = self.arrangement_bus_start()
        {
            self.report.count_in_cancelled = true;
            self.count_in_waiting = false;
            playback.stop_arrangement_bus(frame, beat);
            // A tempo changed in the count-in moves the beat, not the take's first frame.
            self.stop_at(self.span.start);
        }
    }

    pub(super) fn poll_arrangement_count_in(&mut self, playback: &mut Playback) {
        if self.stopping() || !self.count_in_waiting {
            return;
        }
        let Some(plan) = &self.count_in else { return };
        match playback.arrangement_count_in_playing(plan, self.origin.stamp, self.tempo.followed) {
            Some(false) => {}
            Some(true) => self.complete_arrangement_count_in(),
            None => {
                self.request_stop();
                self.report.problem.get_or_insert_with(|| {
                    "Playback changed while the Arrangement recording was starting.".into()
                });
            }
        }
    }

    fn complete_arrangement_count_in(&mut self) {
        self.count_in_waiting = false;
        if let Err(error) = self.recorder.complete_count_in() {
            self.report.problem.get_or_insert_with(|| error.to_string());
        }
    }

    pub(super) fn rolling(&self) -> bool {
        self.rolling.is_some()
    }

    pub(super) fn rolling_waiting(&self) -> bool {
        self.rolling() && self.arrangement_beat.is_none()
    }

    fn prepare_session_pass(
        &mut self,
        playback: &mut Playback,
        follow: bool,
    ) -> Result<(), String> {
        if let Some(session) = self.session.as_mut().filter(|_| follow) {
            session.initial_loss = playback
                .recording_session_loss()
                .ok_or("The playback recording clock is unavailable.")?;
        }
        Ok(())
    }

    pub(super) fn arm_stopped(
        &mut self,
        playback: &mut Playback,
        follow: bool,
    ) -> Result<(), String> {
        self.prepare_session_pass(playback, follow)?;
        let plan = self
            .count_in
            .clone()
            .expect("preparing an Arrangement start");
        if let Some(pass) = playback.start_arrangement_count_in(plan, follow)? {
            self.expect_session_snapshot(pass);
        }
        Ok(())
    }

    pub(super) fn arm_rolling(
        &mut self,
        playback: &mut Playback,
        bus: Option<NodeId>,
        follow_session: bool,
    ) -> Result<(), String> {
        self.prepare_session_pass(playback, follow_session)?;
        let rolling = self.rolling.as_mut().expect("preparing a rolling take");
        let take = playback.arm_arrangement_rolling(&rolling.timing.plan, bus, follow_session)?;
        self.bus = take.bus.map(|capture| BusInput {
            capture,
            routes: std::mem::take(&mut rolling.bus_routes),
            next_frame: 0,
            anchor: None,
        });
        if let Some(pass) = take.session {
            self.expect_session_snapshot(pass);
        }
        Ok(())
    }

    fn accept_rolling_boundary(&mut self) {
        let Some(rolling) = &self.rolling else { return };
        if self.arrangement_beat.is_some() || self.stop.is_some() {
            return;
        }
        match rolling.timing.boundary() {
            Some(Ok((beat, span))) => {
                self.arrangement_beat = Some(beat);
                self.now = span.start;
                self.span = span;
                if let Some(bus) = &mut self.bus {
                    bus.next_frame = span.start;
                }
            }
            Some(Err(error)) => {
                self.report.problem.get_or_insert_with(|| error.to_owned());
                self.stop_at(self.span.start);
            }
            None => (),
        }
    }

    pub(super) fn poll_rolling(&mut self, playback: &mut Playback) {
        self.accept_rolling_boundary();
        let Some(rolling) = &mut self.rolling else {
            return;
        };
        let playing = playback.arrangement_rolling_playing(
            &rolling.timing.plan,
            self.origin.stamp,
            self.tempo.followed,
        );
        rolling.heard |= playing == Some(true);
        if self.stop.is_none()
            && (rolling.timing.plan.clock.rolling_cancelled()
                || playing.is_none()
                || playing == Some(false) && rolling.heard)
        {
            self.report.problem.get_or_insert_with(|| {
                "Arrangement playback changed during recording. Recorded data was retained.".into()
            });
            self.request_stop();
        }
    }

    pub(super) fn arrangement_output_stopped(&mut self, error: Option<&str>) {
        if (self.bus.is_none() || self.arrangement_beat.is_none())
            && self.count_in.is_none()
            && self.rolling.is_none()
        {
            return;
        }
        if let Some(error) = error {
            self.report.problem.get_or_insert_with(|| {
                format!("Arrangement playback stopped. {error} Recorded data was retained.")
            });
        }
        self.request_stop();
    }

    fn observe_bus(&mut self) {
        let Some(bus) = &self.bus else { return };
        self.report.bus_dropped = bus.capture.dropped_frames();
        if let Some(fault) = bus.capture.fault() {
            self.report.problem.get_or_insert_with(|| {
                format!("Internal bus capture stopped ({fault:?}). Recorded data was retained.")
            });
        }
    }

    pub(super) fn request_stop(&mut self) {
        // A take that never launched ends before its planned start and keeps no input.
        self.set_placement();
        if let Some(rolling) = &self.rolling {
            rolling.timing.plan.clock.cancel_rolling();
            self.accept_rolling_boundary();
            if self.arrangement_beat.is_none() {
                self.report.rolling_cancelled = true;
                self.stop_at(self.span.start);
                return;
            }
        }
        if let Some(bus) = &self.bus {
            bus.capture.seal();
            // The tap publishes only post-count-in frames, even if playback has since closed.
            if self.count_in_waiting && bus.end_frame() > self.span.start {
                self.complete_arrangement_count_in();
            }
        }
        let frame = if self.count_in_waiting {
            self.span.start
        } else {
            self.current_frame()
        };
        let frame = self.fixed_end().map_or(frame, |end| frame.min(end));
        self.stop_at(frame);
    }

    fn stop_at(&mut self, frame: u64) {
        if let Some(bus) = &self.bus {
            bus.capture.seal();
        }
        self.observe_bus();
        self.stop.get_or_insert_with(|| {
            let tail = Duration::from_secs_f64(self.delay as f64 / f64::from(self.rate));
            (frame, Instant::now() + tail + RECORDING_STOP_GRACE)
        });
    }

    pub(super) fn sync_slot_bus_loops(&mut self, looped_frames: u64) {
        if let Some(bus) = &mut self.bus {
            bus.resolve_anchor(Some(looped_frames));
        }
    }

    pub(super) fn tick(&mut self) -> bool {
        if self.rolling_waiting() {
            if self.stop.is_some() {
                return true;
            }
            if self.recorder.writer_failed() {
                self.report.problem = Some("Recording journal could not be written.".into());
                self.request_stop();
                return true;
            }
            return false;
        }
        if let Err(error) = self.flush_rolling_loop_mode() {
            self.report.problem.get_or_insert_with(|| error.to_string());
        }
        let status = self.input.as_ref().map(Input::status);
        if let Some(status) = status {
            self.observe_input(status);
        }
        let unplaced = self.unplaced();

        if let Some(bus) = &mut self.bus {
            bus.pump(self.origin.stamp.generation, self.span.punch_in, !unplaced);
            self.now = bus.end_frame();
        }
        self.observe_bus();

        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if let Some(midi) = &mut self.midi {
            if self.rolling.is_some()
                && !self.recorder.rolling_ready()
                && !self.recorder.writer_failed()
            {
                return false;
            }
            if status.is_none() && self.bus.is_none() {
                match midi.now(self.rate) {
                    Ok(frame) => {
                        self.now = midi
                            .routed_end_frame()
                            .map_or(frame, |routed| frame.max(routed));
                    }
                    Err(error) => {
                        self.report.problem.get_or_insert_with(|| error.to_string());
                    }
                }
            }
            if !unplaced
                && let Err(error) = midi.poll(
                    status,
                    self.rate,
                    self.origin.stamp.generation,
                    self.stop.map(|(frame, _)| frame),
                    self.span.punch_in,
                    self.span.punch_out,
                )
            {
                self.report.problem.get_or_insert(error);
            }
        }

        if self.recorder.writer_failed() {
            self.report.problem = Some("Recording journal could not be written.".into());
            self.request_stop();
            return true;
        }
        if self.report.problem.is_some() {
            self.request_stop();
            if self.bus.is_none() {
                return true;
            }
        }
        if let Some(end) = self.span.punch_out
            && self.now >= end
            && !unplaced
        {
            self.stop_at(end);
        }
        let Some((end, timeout)) = self.stop else {
            return false;
        };
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let gamepad_pending = end > self.span.punch_in.unwrap_or(self.span.start)
            && self
                .midi
                .as_ref()
                .is_some_and(|midi| midi.gamepad_pending_at(end));
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        let gamepad_pending = false;
        // A sealed bus can finish before the last latency-corrected input samples arrive.
        // Without the input device, nothing more arrives for its tracks.
        let audio_ready = self.input.is_none() && self.report.input_note.is_some()
            || self.recorder.audio_frames_ready(end);
        if self.now >= end && audio_ready && !gamepad_pending {
            true
        } else if Instant::now() >= timeout {
            self.report.problem.get_or_insert_with(|| {
                if gamepad_pending {
                    "Gamepad input did not reach the stop frame. The recorded MIDI may be incomplete.".into()
                } else {
                    "A recording source did not reach the stop frame. Missing audio is reported in the take.".into()
                }
            });
            true
        } else {
            false
        }
    }

    fn observe_input(&mut self, status: InputStatus) {
        self.now = status.next_frame;
        self.report.device_lost = status.device_lost_frames;
        self.report.monitor_dropped = status.monitor_dropped_frames;
        if let Some(problem) = status.problem {
            self.report.problem.get_or_insert_with(|| {
                format!("Audio input stopped ({problem:?}). Recorded data was retained.")
            });
        }
    }

    pub(super) fn stop_streams(mut self) -> Finalize {
        if let Some(input) = self.input.take() {
            match input.stop() {
                Ok(status) => self.observe_input(status),
                Err(error) => {
                    self.report.problem.get_or_insert_with(|| error.to_string());
                }
            }
        }
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        drop(self.midi.take());
        let placed = !self.unplaced();
        if let Some(bus) = &mut self.bus {
            bus.capture.seal();
            if placed {
                bus.pump(self.origin.stamp.generation, self.span.punch_in, true);
            }
            self.now = bus.end_frame();
        }
        let end = self.stop.map_or(self.now, |(end, _)| end.min(self.now));
        if end > self.span.start
            && let Some(session) = &mut self.session
            && session.waiting_for_snapshot
        {
            session.invalidate();
            self.report
                .problem
                .get_or_insert_with(|| "The initial Session slot snapshot did not arrive.".into());
        }
        if let Some(session) = &mut self.session
            && !session.incomplete
            && session.frame < end
        {
            for &track in session.active.keys() {
                if !session
                    .sink
                    .change(session.stamp.generation, session.frame, track, None)
                {
                    session.sink.invalidate();
                    break;
                }
            }
        }
        if end > self.span.start {
            self.finish_tempo(end);
        }
        if let Some(session) = &self.session
            && (session.waiting_for_snapshot || self.performance_only())
            && self.report.problem.is_some()
        {
            session.sink.invalidate();
        }
        Finalize {
            arrangement: self.arrangement_beat.is_some() || self.session.is_some(),
            origin: self.origin,
            recorder: self.recorder,
            end,
            internal_end: self.bus.as_ref().and_then(BusInput::source_end),
            disarmed_audio: self.edits.disarmed_audio,
            report: self.report,
        }
    }
}

pub(super) enum DisarmAudio {
    Ignored,
    StopTake,
    Land(Box<ndms_recording::Recording>, Option<f64>),
}

pub(super) struct Finalize {
    arrangement: bool,
    origin: Origin,
    recorder: Recorder,
    end: u64,
    internal_end: Option<u64>,
    disarmed_audio: Vec<usize>,
    report: CaptureReport,
}

impl Finalize {
    pub(super) fn arrangement_origin_mut(&mut self) -> Option<&mut Origin> {
        self.arrangement.then_some(&mut self.origin)
    }

    pub(super) fn finish(mut self) -> Finished {
        let parameters = self.origin.landing_parameters();
        if !parameters.is_empty() {
            let result = self
                .origin
                .parameter_snapshot
                .checkpoint_parameters(&parameters)
                .map_err(RecordingError::from)
                .and_then(|checkpoint| self.recorder.checkpoint_parameters(&checkpoint));
            if let Err(error) = result {
                self.report.parameter_recovery_note = Some(format!(
                    "Automation could not be saved to the recovery journal. {error}"
                ));
            }
        }
        let mut recording = self.recorder.finish(self.end);
        if let Ok(take) = &mut recording {
            if let Some(end) = self.internal_end {
                take.end_internal_audio(end);
            }
            if !self.disarmed_audio.is_empty() {
                take.drop_audio_lanes(&self.disarmed_audio);
            }
            self.origin.place_tracks(take);
            let unheard = take.leave_out_unheard_audio();
            if !unheard.is_empty() && self.report.input_note.is_none() {
                let tracks: Vec<_> = (unheard.iter())
                    .map(|&track| self.origin.track_title(track))
                    .collect();
                self.report.input_note = Some(format!("No input reached {}.", tracks.join(", ")));
            }
        }
        let prepared = recording
            .as_ref()
            .ok()
            .filter(|take| self.arrangement && self.report.can_apply(take))
            .map(|take| self.origin.prepare_edit(take));
        Finished {
            prepared,
            origin: self.origin,
            recording,
            report: self.report,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arrangement_count_in_stop_keeps_the_journal_and_leaves_the_project_unchanged() {
        use crate::record::{Phase, RecordingAction};
        use eframe::egui::Context;
        use ndms_project::ProjectDocument;

        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120},
                "tracks": [{"type": 0, "armed": true, "recordInput": -1}]
            }))
            .unwrap();
        let mut app = crate::Desktop::empty(None, Vec::new());
        app.workspace = Some(crate::Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(tmp.path().to_owned());
        app.recording.settings.count_in_bars = 1;
        app.playback.beat = 4.0;
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback.connect_recording_test_clock(session);
        let stamp = session.stamp();

        app.recording_action(RecordingAction::Start, &ctx);
        let Phase::Capturing(capture) = &app.recording.phase else {
            panic!("expected a count-in: {:?}", app.recording.message);
        };
        let journal = capture.directory().to_owned();
        assert!(app.playback.slot_count_pending());
        assert!(capture.takes_parameters());
        assert!(capture.parameter_position().is_none());
        app.dispatch(crate::Action::Stop, &ctx);
        app.finish_take(&ctx);
        assert!(matches!(app.recording.phase, Phase::Idle));
        assert!(!app.playback.slot_count_pending());
        assert!(!app.playback.playing);
        assert_eq!(app.playback.beat, 4.0);
        assert!(
            app.recording
                .message
                .as_deref()
                .unwrap()
                .contains("canceled")
        );
        assert!(
            ndms_recording::recover(&journal)
                .unwrap()
                .takes()
                .is_empty()
        );
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }

    #[test]
    fn f0996_stop_latches_routed_cc_and_discard_selects_the_previous_sweep() {
        use crate::record::{Phase, RecordingAction, Saved};
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_midi::{MidiEvent, MidiEventKind};
        use ndms_project::ProjectDocument;
        use ndms_session::Command;

        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "uid": "cefd396d-bee2-4646-823f-b9887ea9b376",
                "transport": {"bpm": 120},
                "tracks": [
                    {"type": 1, "armed": true, "volume": 1.0, "automation": [
                        {"target": 7, "paramIndex": 1, "points": [
                            {"beat": 0.0, "value": 0.1}, {"beat": 2.0, "value": 0.2}
                        ]}
                    ]},
                    {"type": 1, "armed": true}
                ]
            }))
            .unwrap();
        let before = document.manifest().clone();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let (mut capture, mut input) = Capture::synthetic_midi_preview(
            tmp.path(),
            session,
            Range {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: Some(24_000),
                project_loop: None,
            },
            &[0, 1],
            true,
        );
        let cc = |frame_offset, track, channel, value| MidiEvent {
            frame_offset,
            track,
            channel,
            role: 0,
            kind: MidiEventKind::ControlChange {
                controller: 1,
                value,
            },
        };
        let events = [
            cc(6_000, 0, 1, 127),
            cc(12_000, 1, 7, 32),
            cc(36_000, 0, 4, 63),
        ];
        assert_eq!(input.push(stamp.generation, 0, &events), events.len());
        capture.preview_test_clock(36_000);
        app.recording.phase = Phase::Capturing(Box::new(capture));
        app.dispatch(
            Action::ControllerCommands(vec![Command::SetVolume { track, value: 0.5 }]),
            &ctx,
        );
        let Phase::Capturing(capture) = &mut app.recording.phase else {
            panic!("expected capturing take");
        };
        capture.preview_test_clock(42_000);
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        app.finish_take(&ctx);

        let Phase::Review(review) = &app.recording.phase else {
            panic!("expected take review: {:?}", app.recording.message);
        };
        assert_eq!(review.recording.selected_take(), Some(1));
        let (latest, _) = review
            .save_to(&tmp.path().join("latest.nota"), false)
            .unwrap();
        let latest = &latest.manifest()["tracks"][0];
        let points = latest["automation"][0]["points"].as_array().unwrap();
        assert_eq!(points[0]["value"], 1.0);
        assert!(
            points
                .iter()
                .any(|p| p["beat"] == 0.75 && p["value"] == 63.0 / 127.0)
        );
        assert!(latest["midiClips"].is_null());
        assert_eq!(latest["volume"], 0.5);

        app.dispatch(Action::Recording(RecordingAction::DiscardLatest), &ctx);
        let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
            panic!("expected take review after discarding");
        };
        assert_eq!(review.recording.selected_take(), Some(0));
        let saved = review.save_to(&tmp.path().join("retained.nota"), false);
        app.finish_recording_save(
            &ctx,
            Saved {
                review,
                document: saved,
            },
        );
        let session = &app.workspace.as_ref().unwrap().session;
        let tracks = &session.document().manifest()["tracks"];
        let points = tracks[0]["automation"][0]["points"].as_array().unwrap();
        assert!(points.iter().any(|p| p["beat"] == 1.0 && p["value"] == 1.0));
        assert_eq!(tracks[0]["volume"], 1.0);
        assert!(tracks[0]["midiClips"].is_null());
        let controllers = &tracks[1]["midiClips"][0]["controllers"];
        assert_eq!(controllers[0]["ctl"], 1);
        assert_eq!(controllers[0]["channel"], 8);
        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }

    #[test]
    fn f0876_arrangement_parameter_writes_follow_the_live_scene_tempo() {
        use crate::record::{Phase, Review, Saved};
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_midi::{MidiEvent, MidiEventKind};
        use ndms_project::ProjectDocument;
        use ndms_session::Command;

        let ctx = Context::default();
        let scratch = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120}, "sceneCount": 1,
                "session": {"launchQuant": 2.0, "scenes": [{"index": 0, "tempo": 60}]},
                "tracks": [
                    {"type": 1, "armed": true, "volume": 1.0},
                    {"type": 1, "sessionSlots": [{"scene": 0, "lengthBeats": 8,
                        "notes": [{"pitch": 60, "start": 0, "length": 0.5}]}]}
                ]
            }))
            .unwrap();
        for lost in [false, true] {
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
            let project = &app.workspace.as_ref().unwrap().session;
            let stamp = project.stamp();
            let track = project.track_id(0).unwrap();
            let graph_stamp = GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            };
            let (mut control, mut audio) = ndms_realtime::connect(
                ndms_engine::Renderer::prepare(project.document(), 48_000).unwrap(),
                graph_stamp,
            );
            control.play();
            let (mut capture, mut input) = Capture::synthetic_midi_preview(
                scratch.path(),
                project,
                Range {
                    start: 0,
                    punch_in: None,
                    punch_out: None,
                    loop_frames: None,
                    project_loop: None,
                },
                &[0],
                true,
            );
            capture.expect_session_snapshot(control.start_session_pass(graph_stamp).unwrap());
            assert!(capture.parameter_position().is_none());
            audio.process(&mut vec![[0.; 2]; 24_000]);
            control.queue_scene(graph_stamp, 0).unwrap();
            audio.process(&mut vec![[0.; 2]; 72_000]);
            assert_eq!(control.snapshot().position, 96_000);
            // Transport.h 47-59: two seconds at the scene's 60 BPM. The lane written below plays the
            // opening second at 120 BPM.
            assert!((control.snapshot().session_beat - 2.).abs() < 1e-8);
            while let Some(event) = control.poll_session_event() {
                capture.session_event(event);
            }
            assert_eq!(
                input.push(
                    stamp.generation,
                    96_000,
                    &[MidiEvent {
                        frame_offset: 0,
                        role: 0,
                        channel: 0,
                        track: 0,
                        kind: MidiEventKind::NoteOn {
                            note_id: 1,
                            pitch: 72,
                            velocity: 0.75
                        },
                    }]
                ),
                1
            );
            capture.preview_test_clock(96_000);
            app.recording.phase = Phase::Capturing(Box::new(capture));
            app.dispatch(
                Action::ControllerCommands(vec![Command::SetVolume { track, value: 0.25 }]),
                &ctx,
            );
            let Phase::Capturing(mut capture) = std::mem::take(&mut app.recording.phase) else {
                panic!("expected capturing");
            };
            capture.preview_test_clock(120_000);
            if lost {
                capture.session_position(Some((48_000, 120_000)), Some(1));
                assert!(capture.parameter_position().is_none());
            }
            capture.request_stop();
            assert!(capture.tick());
            app.finish_take_parameters(&mut capture, &ctx);
            let finished = capture.stop_streams().finish();
            let review = Box::new(Review {
                applied: None,
                origin: finished.origin,
                recording: finished.recording.unwrap(),
                report: finished.report,
            });
            let path = scratch
                .path()
                .join(format!("scene-and-automation-{lost}.nota"));
            let document = review.save_to(&path, false);
            assert!(document.is_ok(), "{:?}", document.err());
            app.finish_recording_save(&ctx, Saved { review, document });
            let session = &app.workspace.as_ref().unwrap().session;
            let reopened = ProjectDocument::open(&path).unwrap();
            assert_eq!(session.document().manifest(), reopened.manifest());
            let clock = TempoMap::from_manifest(reopened.manifest()).unwrap();
            let points = reopened.manifest()["tracks"][0]["automation"][0]["points"]
                .as_array()
                .unwrap();
            let start = points.iter().find(|point| point["value"] == 0.25).unwrap();
            assert_eq!(start["beat"], 3.);
            let clip = &reopened.manifest()["tracks"][0]["midiClips"][0];
            let note = &clip["notes"][0];
            assert_eq!(note["pitch"], 72);
            let midi_beat = clip["startBeat"].as_f64().unwrap() + note["start"].as_f64().unwrap();
            assert_eq!(midi_beat, start["beat"].as_f64().unwrap());
            assert!(clock.has_tempo_lane());
            assert_eq!(clock.beat_to_frame(midi_beat, 48_000), 96_000);
            assert_eq!(
                reopened.manifest()["tracks"][1]["midiClips"].is_null(),
                lost
            );
            assert_eq!(points.last().unwrap()["beat"], if lost { 3. } else { 3.5 });
        }
    }

    #[test]
    fn f1022_arrangement_midi_take_keeps_released_pointer_and_latched_controller_together() {
        use crate::record::{Phase, RecordingAction, Saved, parameters};
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_midi::{MidiEvent, MidiEventKind};
        use ndms_project::ProjectDocument;
        use ndms_session::Command;

        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "uid": "68d18f77-eef5-4bf4-b9f1-0afa96b11a87",
                "transport": {"bpm": 120},
                "tracks": [{"type": 1, "armed": true, "volume": 1.0, "pan": 0.0, "devices": [{"builtinKind": 4}]}]
            }))
            .unwrap();
        let before = document.manifest().clone();
        for discard in [false, true] {
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
            let session = &app.workspace.as_ref().unwrap().session;
            let stamp = session.stamp();
            let track = session.track_id(0).unwrap();
            let device = session
                .device_id(track, ndms_session::DeviceKind::Audio, 0)
                .unwrap();
            let (capture, mut input) = Capture::synthetic_midi_preview(
                tmp.path(),
                session,
                Range {
                    start: 0,
                    punch_in: Some(24_000),
                    punch_out: Some(120_000),
                    loop_frames: None,
                    project_loop: None,
                },
                &[0],
                true,
            );
            app.recording.phase = Phase::Capturing(Box::new(capture));
            let command = |value| Command::SetVolume { track, value };
            // A move before the punch must leave neither an edit nor a take contribution.
            app.dispatch(Action::ControllerCommands(vec![command(0.9)]), &ctx);
            let drive_clock = |app: &mut Desktop, frame| {
                let Phase::Capturing(capture) = &mut app.recording.phase else {
                    panic!("expected capturing take");
                };
                capture.preview_test_clock(frame);
            };
            let event = |kind| MidiEvent {
                frame_offset: 0,
                role: 0,
                channel: 0,
                track: 0,
                kind,
            };
            assert_eq!(
                input.push(
                    stamp.generation,
                    24_000,
                    &[event(MidiEventKind::NoteOn {
                        note_id: 1,
                        pitch: 60,
                        velocity: 0.75,
                    })]
                ),
                1
            );
            assert_eq!(
                input.push(
                    stamp.generation,
                    72_000,
                    &[event(MidiEventKind::NoteOff {
                        note_id: 1,
                        pitch: 60,
                        velocity: 0,
                    })]
                ),
                1
            );
            drive_clock(&mut app, 24_000);
            app.dispatch(
                Action::ControllerCommands(vec![
                    command(0.25),
                    Command::SetMute { track, value: true },
                ]),
                &ctx,
            );
            let pan = |value| Command::SetPan { track, value };
            let _ = ctx.run(Default::default(), |ctx| {
                parameters::touch(ctx, stamp, pan(-0.25), false);
                app.record_parameter_drags(ctx);
            });
            drive_clock(&mut app, 48_000);
            let _ = ctx.run(Default::default(), |ctx| {
                parameters::touch(ctx, stamp, pan(0.5), true);
                app.record_parameter_drags(ctx);
                app.dispatch(Action::PanelCommands(stamp, vec![pan(0.5)]), ctx);
                app.finish_parameter_pointer(ctx);
            });
            drive_clock(&mut app, 72_000);
            app.dispatch(
                Action::ControllerCommands(vec![
                    command(0.75),
                    Command::SetDeviceParameter {
                        device,
                        index: 0,
                        value: -3.0,
                    },
                ]),
                &ctx,
            );
            drive_clock(&mut app, 96_000);
            assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
            assert_eq!(
                app.workspace
                    .as_ref()
                    .unwrap()
                    .session
                    .document()
                    .manifest(),
                &before
            );
            app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
            app.finish_take(&ctx);
            let target = tmp.path().join("joined-midi.nota");
            if discard {
                app.dispatch(Action::Recording(RecordingAction::DiscardLatest), &ctx);
                let Phase::Review(review) = &app.recording.phase else {
                    panic!("expected take review");
                };
                assert!(review.recording.takes().is_empty());
                assert!(review.save_to(&target, false).is_err());
                assert!(review.origin.parameters.is_empty());
                assert_eq!(
                    app.workspace
                        .as_ref()
                        .unwrap()
                        .session
                        .document()
                        .manifest(),
                    &before
                );
                continue;
            }
            let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
                panic!("expected take review: {:?}", app.recording.message);
            };
            let journal = review.recording.directory();
            let restored = ndms_recording::recover(journal).unwrap();
            assert!(restored.parameter_recovery_issue().is_none());
            let fresh = ProjectSession::new(document.clone());
            assert_ne!(fresh.track_id(0), Some(track));
            assert_ne!(
                fresh.device_id(
                    fresh.track_id(0).unwrap(),
                    ndms_session::DeviceKind::Audio,
                    0
                ),
                Some(device)
            );
            let (restored_document, _) = restored
                .prepare_for_adoption(&fresh, fresh.stamp())
                .unwrap();
            let restored_track = &restored_document.manifest()["tracks"][0];
            assert_eq!(restored_track["midiClips"][0]["notes"][0]["pitch"], 60);
            assert_eq!(
                restored_track["automation"][2]["points"],
                json!([
                    {"beat":3.0,"value":0.0}, {"beat":3.0,"value":-3.0}, {"beat":4.0,"value":-3.0}
                ])
            );
            let mut changed = fresh.document().manifest().clone();
            changed["tracks"][0]["volume"] = json!(0.99);
            let stale = ProjectSession::new(fresh.document().with_manifest(changed).unwrap());
            assert!(matches!(
                restored.prepare_for_adoption(&stale, stale.stamp()),
                Err(RecordingError::Session(
                    ndms_session::SessionError::SavedDocumentMismatch
                ))
            ));
            std::fs::write(journal.join("parameters.json"), b"{invalid checkpoint").unwrap();
            let malformed = ndms_recording::recover(journal).unwrap();
            assert!(
                malformed
                    .parameter_recovery_issue()
                    .unwrap()
                    .contains("Automation could not be recovered")
            );
            let (media, _) = malformed
                .prepare_for_adoption(&fresh, fresh.stamp())
                .unwrap();
            let media_track = &media.manifest()["tracks"][0];
            assert_eq!(media_track["midiClips"][0]["notes"][0]["pitch"], 60);
            assert!(media_track.get("automation").is_none());
            let document = review.save_to(&target, false);
            app.finish_recording_save(&ctx, Saved { review, document });
            let track = &app
                .workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["tracks"][0];
            assert_eq!(track["midiClips"][0]["notes"][0]["pitch"], 60);
            assert_eq!(
                track["automation"][0]["points"],
                json!([
                    {"beat":1.0,"value":0.0}, {"beat":1.0,"value":-0.25}, {"beat":2.0,"value":0.5}
                ])
            );
            assert_eq!(
                track["automation"][1]["points"],
                json!([
                    {"beat":1.0,"value":1.0}, {"beat":1.0,"value":0.25},
                    {"beat":3.0,"value":0.75}, {"beat":4.0,"value":0.75}
                ])
            );
            assert_eq!(track["automation"], restored_track["automation"]);
            assert!(track.get("mute").is_none());
            app.dispatch(Action::Undo, &ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            assert!(!session.can_undo());
            assert_eq!(session.document().manifest(), &before);
            app.dispatch(Action::Redo, &ctx);
            let track = &app
                .workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["tracks"][0];
            assert_eq!(track["midiClips"][0]["notes"][0]["pitch"], 60);
            assert_eq!(track["volume"], 0.75);
            assert_eq!(track["pan"], 0.5);
        }
    }

    #[test]
    fn f1022_loop_take_selection_and_discard_keep_the_matching_automation() {
        use crate::record::live_midi::tests::event;
        use crate::record::{Phase, RecordingAction};
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_project::ProjectDocument;
        use ndms_session::Command;

        let ctx = Context::default();
        let temp = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120},
                "tracks": [{"type": 1, "armed": true, "volume": 1.0}]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let (capture, mut input) = Capture::synthetic_midi_preview(
            temp.path(),
            session,
            Range {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: Some(24_000),
                project_loop: None,
            },
            &[0],
            true,
        );
        app.recording.phase = Phase::Capturing(Box::new(capture));
        for frame in [0, 24_000] {
            assert_eq!(
                input.push(stamp.generation, frame + 1, &[event(0, false)]),
                1
            );
            assert_eq!(
                input.push(stamp.generation, frame + 6_000, &[event(0, true)]),
                1
            );
        }
        for (frame, value) in [(12_000, Some(0.25)), (36_000, Some(0.75)), (48_000, None)] {
            let Phase::Capturing(capture) = &mut app.recording.phase else {
                panic!("expected capturing take");
            };
            capture.preview_test_clock(frame);
            if let Some(value) = value {
                app.dispatch(
                    Action::ControllerCommands(vec![Command::SetVolume { track, value }]),
                    &ctx,
                );
            }
        }
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        app.finish_take(&ctx);
        let saved_points = |app: &Desktop, file: &str| {
            let Phase::Review(review) = &app.recording.phase else {
                panic!("expected take review");
            };
            let (project, _) = review.save_to(&temp.path().join(file), false).unwrap();
            project.manifest()["tracks"][0]["automation"][0]["points"].clone()
        };
        assert_eq!(
            saved_points(&app, "latest.nota"),
            json!([
                {"beat":0.0,"value":0.25},
                {"beat":0.5,"value":0.75}, {"beat":1.0,"value":0.75}
            ])
        );
        app.recording_action(RecordingAction::SelectTake(0), &ctx);
        let earlier = json!([
            {"beat":0.5,"value":1.0}, {"beat":0.5,"value":0.25}, {"beat":1.0,"value":0.25}
        ]);
        assert_eq!(saved_points(&app, "earlier.nota"), earlier);
        app.recording_action(RecordingAction::SelectTake(1), &ctx);
        app.recording_action(RecordingAction::DiscardLatest, &ctx);
        assert_eq!(saved_points(&app, "after-discard.nota"), earlier);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"][0]["points"],
            earlier
        );
        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(session.document().manifest()["tracks"][0]["automation"].is_null());
        assert!(!session.can_undo());
    }

    #[test]
    fn arrangement_rolling_record_retry_and_stop_preserve_playback_and_land_callback_takes() {
        use crate::Action;
        use crate::record::{Phase, RecordingAction, Saved, stepped::SteppedClock};
        use eframe::egui::Context;
        use ndms_media::Audio;
        use ndms_project::ProjectDocument;
        use ndms_session::Command;

        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let asset = Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.125]; 96_000],
        };
        asset.write_wav(&tmp.path().join("source.wav")).unwrap();
        let document = ProjectDocument::new()
            .with_asset_roots(&[tmp.path().to_owned()]).unwrap()
            .with_manifest(json!({
                "formatVersion": 39, "uid": "68d18f77-eef5-4bf4-b9f1-0afa96b11a87",
                "transport": {"bpm": 120},
                "tracks": [
                    {"type": 0, "audioClips": [{"sample":"source.wav","startBeat":0,"lengthFrames":96000,"gain":1}]},
                    {"type": 0, "armed": true, "recordInput": -1}
                ]
            }))
            .unwrap();
        let mut app = crate::Desktop::empty(None, Vec::new());
        app.workspace = Some(crate::Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(tmp.path().to_owned());
        app.recording.settings.count_in_bars = 4;
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.seek(0.5);
        app.playback.play_recording_test_clock();
        clock.run_until(&mut app, "playback from beat 0.5", |app| {
            app.playback.input_clock().unwrap().1 > 12_000
        });
        let before = app.playback.input_clock().unwrap().1;
        app.recording_action(RecordingAction::Start, &ctx);
        assert!(!app.playback.slot_count_pending());
        clock.run_until(&mut app, "the rolling take", |app| {
            app.recording_tick(&ctx);
            let Phase::Capturing(capture) = &app.recording.phase else {
                panic!("expected a rolling take: {:?}", app.recording.message);
            };
            capture.arrangement_beat().is_some() && capture.now >= capture.span.start + 1024
        });
        let Phase::Capturing(capture) = &app.recording.phase else {
            unreachable!();
        };
        assert!(capture.rolling());
        assert!(capture.span.start >= before);
        let first_journal = capture.directory().to_owned();
        let before_manifest = app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()
            .clone();
        let track = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
        app.dispatch(
            Action::ControllerCommands(vec![Command::SetPan { track, value: 0.75 }]),
            &ctx,
        );
        app.recording_action(RecordingAction::RetryTake, &ctx);
        clock.run_until(&mut app, "the restarted take", |app| {
            app.recording_tick(&ctx);
            matches!(&app.recording.phase, Phase::Capturing(capture)
                if capture.directory() != first_journal
                    && capture.arrangement_beat().is_some()
                    && capture.now >= capture.span.start + 1024)
        });
        let Phase::Capturing(capture) = &app.recording.phase else {
            unreachable!();
        };
        let start = capture.span.start;
        assert_eq!(start, 12_000);
        assert!(app.playback.playing);
        assert!(!app.playback.slot_count_pending());
        let previous = ndms_recording::recover(&first_journal).unwrap();
        assert!(previous.takes()[0].start_frame >= before);
        app.dispatch(
            Action::ControllerCommands(vec![Command::SetVolume { track, value: 0.5 }]),
            &ctx,
        );
        app.recording_action(RecordingAction::Stop, &ctx);
        clock.run_until(&mut app, "the finished take", |app| {
            app.recording_tick(&ctx);
            !app.recording.capturing()
        });
        let Phase::Review(review) = &app.recording.phase else {
            panic!("rolling take didn't finish: {:?}", app.recording.message);
        };
        assert!(review.report.problem.is_none());
        assert!(app.playback.playing);
        assert!(app.playback.arrangement_callback_playing());
        let take = &review.recording.takes()[0];
        assert_eq!(take.start_frame, start);
        assert!(take.frame_count >= 1024);
        assert_eq!(take.audio[0].missing_frames, 0);
        let audio = Audio::read(&take.audio[0].path).unwrap();
        let mut expected = vec![[0.0; 2]; audio.frames.len()];
        let landed = &app.workspace.as_ref().unwrap().session;
        assert!(landed.is_dirty());
        assert_eq!(
            landed.document().manifest()["tracks"][1]["audioClips"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let mut renderer = ndms_engine::Renderer::prepare(&review.origin.document, 48_000).unwrap();
        renderer.seek(start);
        renderer.process(&mut expected);
        assert!(expected.iter().any(|frame| *frame != [0.0; 2]));
        assert_eq!(audio.frames, expected);
        let end = take.start_frame + take.frame_count;
        // Wait for the output to acknowledge the newly recorded revision.
        clock.run_until(&mut app, "the recorded revision", |app| {
            let workspace = app.workspace.as_mut().unwrap();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                16.,
                Default::default(),
                |_| {},
            );
            app.playback.input_clock().is_some()
        });
        let after = app.playback.input_clock().unwrap().1;
        assert!(app.playback.playing);
        assert!(after >= end);
        let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
            unreachable!();
        };
        let document = review.save_to(&tmp.path().join("joined-audio.nota"), false);
        app.finish_recording_save(&ctx, Saved { review, document });
        let row = &app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][1];
        assert_eq!(row["audioClips"].as_array().unwrap().len(), 1);
        assert_eq!(row["automation"].as_array().unwrap().len(), 1);
        assert_eq!(row["automation"][0]["target"], 0);
        assert_eq!(row["volume"], 0.5);
        assert!(row.get("pan").is_none());
        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let mut after_undo = session.document().manifest().clone();
        let rebased_clip = &mut after_undo["tracks"][0]["audioClips"][0];
        let source = session
            .document()
            .resolve_sample(rebased_clip["sample"].as_str().unwrap())
            .unwrap();
        assert_eq!(Audio::read(&source).unwrap().frames, asset.frames);
        rebased_clip["sample"] = before_manifest["tracks"][0]["audioClips"][0]["sample"].clone();
        assert_eq!(after_undo, before_manifest);
        assert!(!session.can_undo());
    }

    #[test]
    fn input_pick_uses_one_based_manifest_and_checks_the_full_pair() {
        let track = json!({"inputFirst": 2, "inputWidth": 2});
        let (first, width) = hardware_channels(&track).unwrap();
        assert_eq!(
            input_channels(first, width, 3),
            Ok(InputChannels::Stereo(ChannelPair { left: 1, right: 2 }))
        );
        assert!(input_channels(first, width, 2).is_err());
        assert!(hardware_channels(&json!({"recordInput": 1})).is_err());
        assert_eq!(hardware_channels(&json!({"inputChannels": 2})), Ok((1, 1)));
    }

    #[test]
    fn arrangement_internal_bus_records_post_fader_master_or_track_and_punches_two_destinations() {
        use ndms_engine::Renderer;
        use ndms_media::Audio;
        use ndms_project::ProjectDocument;

        let scratch = tempfile::tempdir().unwrap();
        let rate = 32_000;
        let start = 1_600;
        let mut impulse = vec![[0.0; 2]; 2_000];
        impulse[1_613] = [0.25, -0.125];
        Audio {
            sample_rate: rate,
            frames: impulse,
        }
        .write_wav(&scratch.path().join("pulse.wav"))
        .unwrap();

        for (source, expected) in [(-1, [0.375, -0.1875]), (2, [0.125, -0.0625])] {
            let clip = json!({"sample":"pulse.wav","startBeat":0,"lengthFrames":2000,"gain":1});
            let document = ProjectDocument::new()
                .with_asset_roots(&[scratch.path().to_owned()])
                .unwrap()
                .with_manifest(json!({
                    "formatVersion":39,
                    "transport":{"bpm":120},
                    "tracks":[
                        {"type":0,"volume":0.5,"audioClips":[clip]},
                        {"type":0,"volume":1,"audioClips":[clip],"monitor":true},
                        {"type":0,"armed":true,"recordInput":source,"monitor":source == -1},
                        {"type":0,"armed":true,"recordInput":source},
                        {"type":0,"recordInput":2,"monitor":true,"volume":0}
                    ]
                }))
                .unwrap();
            let session = ProjectSession::new(document);
            let origin = Origin::from_session(&session);
            let stamp = GraphStamp {
                generation: origin.stamp.generation,
                revision: origin.stamp.revision,
            };
            let document = crate::playback::Playback::live_recording_document(&session).unwrap();
            assert_eq!(document.manifest()["tracks"][1]["monitor"], false);
            assert_eq!(document.manifest()["tracks"][4]["monitor"], true);
            assert_eq!(session.document().manifest()["tracks"][1]["monitor"], true);
            let (mut control, mut output) =
                ndms_realtime::connect(Renderer::prepare(&document, rate).unwrap(), stamp);
            let settings = Settings {
                audio_device: Some("synthetic:unavailable".into()),
                delay_in: 40,
                delay_out: 30,
                punch_enabled: true,
                punch_in: 8.0 / 16_000.0,
                punch_out: 24.0 / 16_000.0,
                multi_audio_routes: true,
                ..Settings::default()
            };
            assert!(!has_armed_hardware(&session, &settings));
            let node = arrangement_bus(&session, &settings).unwrap().unwrap();
            let tap = control.start_bus_capture(stamp, node, 256).unwrap();
            let (mut capture, monitor) = Capture::start(
                scratch.path(),
                origin,
                &session,
                &settings,
                Some(rate),
                Target::Arrangement {
                    beat: 0.1,
                    bus: Some((rate, tap)),
                    count_in: None,
                },
            )
            .unwrap();
            assert!(monitor.is_none());
            assert_eq!(capture.arrangement_bus_start(), Some((start, 0.1)));
            control.seek(start);
            control.play();
            output.process(&mut [[0.0; 2]; 24]);
            assert!(capture.tick());
            output.process(&mut [[0.0; 2]; 32]);

            let finished = capture.stop_streams().finish();
            assert!(finished.report.problem.is_none());
            let recording = finished.recording.unwrap();
            let [take] = recording.takes() else {
                panic!("expected one punched take");
            };
            assert_eq!((take.start_frame, take.frame_count), (start + 8, 16));
            assert_eq!(
                take.audio
                    .iter()
                    .map(|track| track.track)
                    .collect::<Vec<_>>(),
                [2, 3]
            );
            let mut pcm = vec![[0.0; 2]; 16];
            pcm[5] = expected.map(|sample| sample * std::f32::consts::FRAC_1_SQRT_2);
            for route in &take.audio {
                let (audio, channels) =
                    Audio::read_wav_file(&std::fs::File::open(&route.path).unwrap()).unwrap();
                assert_eq!(
                    (audio.sample_rate, channels, route.missing_frames),
                    (rate, 2, 0)
                );
                assert_eq!(audio.frames, pcm);
            }

            let path = scratch.path().join(format!("recorded-{source}.nota"));
            recording.commit(&session, session.stamp(), &path).unwrap();
            let reopened = ProjectDocument::open(&path).unwrap();
            let tempo = TempoMap::from_manifest(reopened.manifest()).unwrap();
            for track in [2, 3] {
                let clip = &reopened.manifest()["tracks"][track]["audioClips"][0];
                assert_eq!(
                    tempo.beat_to_frame(clip["startBeat"].as_f64().unwrap(), rate),
                    start + 8
                );
                assert_eq!(clip["lengthFrames"], 16);
                let path = reopened
                    .resolve_sample(clip["sample"].as_str().unwrap())
                    .unwrap();
                let (audio, _) = Audio::read_wav_file(&std::fs::File::open(path).unwrap()).unwrap();
                assert_eq!(audio.frames, pcm);
            }
        }
    }

    #[test]
    fn f0901_arrangement_records_primary_group_return_or_master_and_undoes_the_take() {
        use crate::Action;
        use crate::arrangement::add_track::{AddTrack, NewTrack};
        use crate::record::{Phase, RecordingAction, Saved};
        use eframe::egui::Context;
        use ndms_media::Audio;
        use ndms_project::ProjectDocument;
        use ndms_session::{Command, RecordInput};

        let ctx = Context::default();
        let scratch = tempfile::tempdir().unwrap();
        let rate = 48_000;
        let pulse_frame = 269;
        let pulse = [0.5, -0.25];
        let center = std::f32::consts::FRAC_1_SQRT_2;
        let group_gain = center * 0.5;
        let return_gain = center * 0.5 * (center * 0.25);
        let mut source = Audio {
            sample_rate: rate,
            frames: vec![[0.0; 2]; 2_048],
        };
        source.frames[pulse_frame] = pulse;
        source.write_wav(&scratch.path().join("pulse.wav")).unwrap();

        for (name, node, gain, existing_track, stop) in [
            (
                "group",
                NodeId::Track(1),
                group_gain,
                Some(json!({"type": 0, "groupId": 1, "monitor": true})),
                Action::Stop,
            ),
            (
                "return",
                NodeId::Track(2),
                return_gain,
                Some(json!({"type": 0, "sends": [1.0], "monitor": true})),
                Action::PlayStop,
            ),
            (
                "master",
                NodeId::Master,
                (group_gain + return_gain) * 0.5,
                None,
                Action::PlayPause,
            ),
        ] {
            let mut tracks = vec![
                json!({"type": 0, "groupId": 1, "sends": [0.5],
                    "audioClips": [{"sample": "pulse.wav", "lengthFrames": 2048}]}),
                json!({"type": 3, "volume": 0.5}),
                json!({"type": 2, "returnIndex": 0, "volume": 0.25}),
            ];
            let add_track = existing_track.is_none();
            tracks.extend(existing_track);
            tracks.extend([
                json!({"type": 0, "armed": true}),
                json!({"type": 0, "armed": true, "recordInput": -1}),
            ]);
            let document = ProjectDocument::new()
                .with_asset_roots(&[scratch.path().to_owned()])
                .unwrap()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "uid": "f627a7ea-d7f3-4aa4-a779-f805fdb02b22",
                    "transport": {"bpm": 120, "masterVolume": 0.5},
                    "tracks": tracks,
                }))
                .unwrap();
            let mut app = crate::Desktop::empty(None, Vec::new());
            app.workspace = Some(crate::Workspace::new(document, &ctx, false));
            app.recording.recovery_root = Some(scratch.path().join(name));
            let workspace = app.workspace.as_mut().unwrap();
            if add_track {
                let action = Action::AddTrack(
                    workspace.session.stamp(),
                    AddTrack {
                        kind: NewTrack::Audio,
                        after: workspace.session.track_id(1),
                    },
                );
                app.dispatch(action, &ctx);
            } else {
                workspace
                    .arrangement
                    .select_added_track(workspace.session.track_id(3).unwrap());
            }
            let workspace = app.workspace.as_ref().unwrap();
            let track = workspace.selected_track().unwrap();
            let index = workspace.session.track_index(track).unwrap();
            assert_eq!(index, if add_track { 2 } else { 3 });
            let input = match node {
                NodeId::Track(index) => RecordInput::Track {
                    track: workspace.session.track_id(index).unwrap(),
                },
                NodeId::Master => RecordInput::Master,
            };
            app.dispatch(
                Action::Commands(vec![
                    Command::SetTrackRecordInput { track, input },
                    Command::SetArmed { track, value: true },
                ]),
                &ctx,
            );
            let session = &app.workspace.as_ref().unwrap().session;
            let before = session.document().manifest().clone();
            app.playback.connect_recording_test_clock(session);
            app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                app.recording_tick(&ctx);
                let Phase::Capturing(capture) = &app.recording.phase else {
                    panic!("{name}: {:?}", app.recording.message);
                };
                assert_eq!(capture.report().skipped_audio_tracks, 2);
                if capture.now >= 1_536 {
                    break;
                }
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(1));
            }
            app.dispatch(stop, &ctx);
            assert!(
                matches!(&app.recording.phase, Phase::Capturing(capture) if capture.stopping()),
                "{name} transport did not stop the recording"
            );
            while !matches!(app.recording.phase, Phase::Review(_)) {
                app.recording_tick(&ctx);
                assert!(
                    Instant::now() < until,
                    "{name}: {:?}",
                    app.recording.message
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
                unreachable!();
            };
            assert!(!app.playback.playing);
            assert_eq!(app.playback.beat, 0.0);
            assert!(review.report.problem.is_none());
            let [take] = review.recording.takes() else {
                panic!("expected one {name} take");
            };
            let [route] = take.audio.as_slice() else {
                panic!("expected one {name} audio file");
            };
            assert_eq!(
                (take.start_frame, route.track, route.missing_frames),
                (0, index, 0)
            );
            let mut expected = vec![[0.0; 2]; take.frame_count as usize];
            expected[pulse_frame] = pulse.map(|sample| sample * gain);
            let (pcm, channels) =
                Audio::read_wav_file(&std::fs::File::open(&route.path).unwrap()).unwrap();
            assert_eq!((pcm.sample_rate, channels), (rate, 2));
            assert_eq!(pcm.frames.len(), expected.len(), "{name}");
            if let Some(frame) = pcm.frames.iter().zip(&expected).position(|(a, b)| a != b) {
                panic!(
                    "{name} frame {frame}: {:?} != {:?}",
                    pcm.frames[frame], expected[frame]
                );
            }

            let path = scratch.path().join(format!("{name}.nota"));
            let document = review.save_to(&path, false);
            app.finish_recording_save(&ctx, Saved { review, document });
            let session = &app.workspace.as_ref().unwrap().session;
            assert_eq!(session.document().root(), path.canonicalize().unwrap());
            let rows = &session.document().manifest()["tracks"];
            for (other, row) in rows.as_array().unwrap().iter().enumerate() {
                if other != index && before["tracks"][other]["armed"] == true {
                    assert!(row["audioClips"].is_null());
                    assert!(row["takes"].is_null());
                }
            }
            let [clip] = rows[index]["audioClips"].as_array().unwrap().as_slice() else {
                panic!("expected one landed {name} clip");
            };
            let audio_path = session
                .document()
                .resolve_sample(clip["sample"].as_str().unwrap())
                .unwrap();
            assert!(
                Audio::read(&audio_path).unwrap().frames == expected,
                "landed {name} PCM"
            );
            let saved = session.document().manifest().clone();
            app.dispatch(Action::Undo, &ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            let mut after = session.document().manifest().clone();
            after["tracks"][0]["audioClips"][0]["sample"] =
                before["tracks"][0]["audioClips"][0]["sample"].clone();
            assert_eq!(after, before, "{name} undo");
            assert!(session.can_redo());
            app.dispatch(Action::Redo, &ctx);
            let restored = app.workspace.as_ref().unwrap().session.document();
            assert_eq!(restored.manifest(), &saved, "{name} redo");
            let sample = restored.manifest()["tracks"][index]["audioClips"][0]["sample"]
                .as_str()
                .unwrap();
            assert_eq!(
                Audio::read(&restored.resolve_sample(sample).unwrap())
                    .unwrap()
                    .frames,
                expected
            );
        }
    }

    #[test]
    fn arrangement_internal_bus_keeps_recording_after_128_missing_frames() {
        use ndms_engine::Renderer;
        use ndms_media::Audio;
        use ndms_project::ProjectDocument;

        let scratch = tempfile::tempdir().unwrap();
        let rate = 48_000;
        let frames: Vec<_> = [[0.125; 2], [0.25; 2], [0.5; 2]]
            .into_iter()
            .flat_map(|frame| [frame; 128])
            .collect();
        Audio {
            sample_rate: rate,
            frames,
        }
        .write_wav(&scratch.path().join("bus.wav"))
        .unwrap();
        let document = ProjectDocument::new()
            .with_asset_roots(&[scratch.path().to_owned()])
            .unwrap()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[
                    {"type":0,"audioClips":[{"sample":"bus.wav","lengthFrames":384}]},
                    {"type":0,"armed":true,"recordInput":-1}
                ]
            }))
            .unwrap();
        let session = ProjectSession::new(document);
        let origin = Origin::from_session(&session);
        let stamp = GraphStamp {
            generation: origin.stamp.generation,
            revision: origin.stamp.revision,
        };
        let (mut control, mut output) =
            ndms_realtime::connect(Renderer::prepare(session.document(), rate).unwrap(), stamp);
        let tap = control
            .start_bus_capture(stamp, NodeId::Master, 128)
            .unwrap();
        let (mut capture, _) = Capture::start(
            scratch.path(),
            origin,
            &session,
            &Settings::default(),
            None,
            Target::Arrangement {
                beat: 0.0,
                bus: Some((rate, tap)),
                count_in: None,
            },
        )
        .unwrap();

        control.play();
        let mut first = [[0.0; 2]; 128];
        let mut gap_source = [[0.0; 2]; 128];
        output.process(&mut first);
        output.process(&mut gap_source);
        assert!(gap_source.iter().flatten().any(|sample| *sample != 0.0));
        assert!(!capture.tick());
        assert!(!capture.stopping());
        assert_eq!(capture.report().bus_dropped, 128);
        let mut later = [[0.0; 2]; 128];
        output.process(&mut later);
        assert!(!capture.tick());
        assert!(first.iter().flatten().any(|sample| *sample != 0.0));
        assert!(later.iter().flatten().any(|sample| *sample != 0.0));
        assert_ne!(first, later);

        capture.request_stop();
        assert!(capture.tick());
        let finished = capture.stop_streams().finish();
        assert!(finished.report.problem.is_none());
        assert_eq!(finished.report.bus_dropped, 128);
        // Nota ea4778c2 appends the dropped frames as silence and lands the take
        // (recording/EngineRecording.cpp 351-358).
        assert!(matches!(finished.prepared, Some(Ok(_))));
        let recording = finished.recording.unwrap();
        let [take] = recording.takes() else {
            panic!("expected one take");
        };
        assert_eq!((take.start_frame, take.frame_count), (0, 384));
        assert_eq!(
            take.audio[0].gaps.as_slice(),
            std::slice::from_ref(&(128..256))
        );
        let (audio, channels) =
            Audio::read_wav_file(&std::fs::File::open(&take.audio[0].path).unwrap()).unwrap();
        assert_eq!((audio.sample_rate, channels), (rate, 2));
        assert_eq!(audio.frames[..128], first);
        assert_eq!(audio.frames[128..256], [[0.0; 2]; 128]);
        assert_eq!(audio.frames[256..], later);
    }

    #[test]
    fn arrangement_internal_bus_and_synthetic_physical_input_share_take_with_separate_delays() {
        mixed_bus_take(false);
    }

    #[test]
    fn f0901_f1022_output_loss_keeps_the_delayed_physical_tail_and_active_drag() {
        mixed_bus_take(true);
    }

    fn mixed_bus_take(lose_output: bool) {
        use crate::record::{Phase, Saved, parameters};
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_engine::Renderer;
        use ndms_media::Audio;
        use ndms_project::ProjectDocument;
        use ndms_session::Command;

        let ctx = Context::default();
        let scratch = tempfile::tempdir().unwrap();
        let rate = 48_000;
        let start = 1_200;
        let mut sample = vec![[0.0; 2]; 2_000];
        sample[1_211] = [0.5, -0.25];
        Audio {
            sample_rate: rate,
            frames: sample,
        }
        .write_wav(&scratch.path().join("pulse.wav"))
        .unwrap();
        let document = ProjectDocument::new()
            .with_asset_roots(&[scratch.path().to_owned()])
            .unwrap()
            .with_manifest(json!({
                "formatVersion":39,
                "uid":"dc477fde-4480-4d02-9355-ce27121adcf5",
                "transport":{"bpm":120},
                "tracks":[
                    {"type":0,"audioClips":[{"sample":"pulse.wav","lengthFrames":2000}]},
                    {"type":0,"armed":true,"recordInput":-1},
                    {"type":0,"armed":true,"inputWidth":1},
                    {"type":0,"armed":true,"recordInput":-1}
                ]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let origin = Origin::from_session(session);
        let stamp = GraphStamp {
            generation: origin.stamp.generation,
            revision: origin.stamp.revision,
        };
        let settings = Settings {
            multi_audio_routes: true,
            delay_in: 3,
            delay_out: 4,
            ..Settings::default()
        };
        assert!(has_armed_hardware(session, &settings));
        let node = arrangement_bus(session, &settings).unwrap().unwrap();
        let tracks = session.document().manifest()["tracks"].as_array().unwrap();
        let config = RecordingConfig {
            generation: stamp.generation,
            sample_rate: rate,
            start_frame: start,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
            audio_queue_frames: 128,
            event_queue_capacity: 8,
            audio: [2, 1, 3]
                .map(|index| {
                    audio_source(&tracks[index], index, tracks.len())
                        .unwrap()
                        .route(index, &settings)
                })
                .to_vec(),
            midi: Vec::new(),
            session_slots: false,
        };
        let (mut inputs, recorder) = open(scratch.path(), config, None).unwrap();
        let mut physical = inputs.audio.remove(0);
        let (mut control, mut output) =
            ndms_realtime::connect(Renderer::prepare(session.document(), rate).unwrap(), stamp);
        let bus = BusInput {
            capture: control.start_bus_capture(stamp, node, 128).unwrap(),
            routes: inputs.audio,
            next_frame: start,
            anchor: None,
        };
        let tempo = session.playback_tempo().unwrap();
        let track = session.track_id(1).unwrap();
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let fader_track = session.track_id(2).unwrap();
        let pointer_track = session.track_id(3).unwrap();
        let session_stamp = session.stamp();
        app.recording.phase = Phase::Capturing(Box::new(Capture {
            origin,
            recorder,
            input: None,
            bus: Some(bus),
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            midi: None,
            rate,
            span: range(&tempo, rate, 0.05, &settings, &Value::Null).unwrap(),
            parameter_tempo: Some(tempo),
            parameter_writes: BTreeMap::new(),
            automation_history: None,
            parameter_lap: None,
            arrangement_beat: Some(0.05),
            count_in: None,
            count_in_waiting: false,
            rolling: None,
            delay: 7,
            now: start,
            stop: None,
            report: CaptureReport::default(),
            session: None,
            monitoring: false,
            tempo: Default::default(),
            edits: Default::default(),
            placement: None,
        }));
        control.seek(start);
        control.play();
        app.playback.playing = true;
        output.process(&mut [[0.0; 2]; 16]);
        app.recording_tick(&ctx);
        app.dispatch(
            Action::ControllerCommands(vec![Command::SetVolume { track, value: 0.5 }]),
            &ctx,
        );
        let drag = |app: &mut Desktop, value, released| {
            let _ = ctx.run(Default::default(), |ctx| {
                parameters::touch(
                    ctx,
                    session_stamp,
                    Command::SetPan {
                        track: pointer_track,
                        value,
                    },
                    released,
                );
                app.record_parameter_drags(ctx);
                if released {
                    app.finish_parameter_pointer(ctx);
                }
            });
        };
        drag(&mut app, -0.25, false);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        assert!(app.sample_hardware_fader(
            session_stamp,
            &Command::SetVolume {
                track: fader_track,
                value: 0.625,
            }
        ));
        output.process(&mut [[0.0; 2]; 16]);
        let mut loopback = [[0.0; 2]; 32];
        loopback[18] = [0.75; 2];
        physical.push(stamp.generation, start, &loopback);
        if lose_output {
            drop(output);
        } else {
            app.dispatch(
                Action::Recording(crate::record::RecordingAction::Toggle),
                &ctx,
            );
        }
        app.recording_tick(&ctx);
        let Phase::Capturing(capture) = &app.recording.phase else {
            panic!("finalized before the physical input reached the bus stop frame");
        };
        assert!(capture.stopping());
        assert!(!capture.recorder.audio_frames_ready(start + 32));
        drag(&mut app, 0.75, true);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        app.release_hardware_fader(
            ndms_session::AutomationTarget::Volume { track: fader_track },
            &ctx,
        );
        let mut tail = [[0.0; 2]; 7];
        tail[6] = [-0.625; 2];
        assert_eq!(physical.push(stamp.generation, start + 32, &tail), 7);
        app.recording_tick(&ctx);
        assert!(!matches!(app.recording.phase, Phase::Capturing(_)));
        app.recording.wait_for_writers();
        app.recording_tick(&ctx);
        let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
            panic!("expected mixed take: {:?}", app.recording.message);
        };
        assert_eq!(review.report.problem.is_some(), lose_output);
        let landed = &app.workspace.as_ref().unwrap().session;
        if lose_output {
            assert_eq!(
                landed.document().manifest(),
                review.origin.document.manifest()
            );
            assert_eq!(landed.stamp(), review.origin.stamp);
        } else {
            assert!(landed.is_dirty());
            assert!(landed.document().manifest()["tracks"][1]["audioClips"].is_array());
        }
        let [take] = review.recording.takes() else {
            panic!("expected one mixed take");
        };
        assert_eq!((take.start_frame, take.frame_count), (start, 32));
        assert_eq!(take.audio.len(), 3);
        assert!(take.audio.iter().all(|route| route.missing_frames == 0));
        let path = scratch.path().join("mixed.nota");
        let document = review.save_to(&path, false);
        app.finish_recording_save(&ctx, Saved { review, document });
        let saved = ProjectDocument::open(&path).unwrap();
        let rows = &saved.manifest()["tracks"];
        for (track, target, value) in [
            (1, 0, 0.5),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            (2, 0, 0.625),
            (3, 1, -0.25),
        ] {
            let lane = &rows[track]["automation"][0];
            assert_eq!(lane["target"], target);
            let points = lane["points"].as_array().unwrap();
            assert_eq!(points.last().unwrap()["value"], value);
            assert_eq!(
                points.last().unwrap()["beat"],
                (start + 32) as f64 / 24_000.0
            );
        }
        let mut master = [[0.0; 2]; 32];
        master[11] = [0.5, -0.25].map(|sample| sample * std::f32::consts::FRAC_1_SQRT_2);
        let mut mono = [[0.0; 2]; 32];
        mono[11] = [0.75; 2];
        mono[31] = [-0.625; 2];
        for (index, width, expected) in [(1, 2, master), (2, 1, mono), (3, 2, master)] {
            let clip = &rows[index]["audioClips"][0];
            assert_eq!(clip["startBeat"], 0.05);
            assert_eq!(clip["lengthFrames"], 32);
            let path = saved
                .resolve_sample(clip["sample"].as_str().unwrap())
                .unwrap();
            let (audio, channels) =
                Audio::read_wav_file(&std::fs::File::open(path).unwrap()).unwrap();
            assert_eq!(channels, width);
            assert_eq!(audio.frames, expected);
        }
        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(!session.can_undo());
        for row in &session.document().manifest()["tracks"].as_array().unwrap()[1..] {
            assert!(row["audioClips"].is_null());
            assert!(row["automation"].is_null());
        }
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            saved.manifest()
        );
    }

    #[test]
    fn f0901_primary_physical_input_leaves_later_bus_unrecorded() {
        use ndms_project::ProjectDocument;

        let scratch = tempfile::tempdir().unwrap();
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "tracks": [
                        {"type": 0, "armed": true, "inputFirst": 1, "inputWidth": 1},
                        {"type": 0, "armed": true, "recordInput": -1}
                    ],
                }))
                .unwrap(),
        );
        let settings = Settings::default();
        assert!(has_armed_hardware(&session, &settings));
        assert_eq!(arrangement_bus(&session, &settings), Ok(None));

        let settings = Settings {
            disabled_inputs: [0].into(),
            ..settings
        };
        let result = Capture::start(
            scratch.path(),
            Origin::from_session(&session),
            &session,
            &settings,
            None,
            Target::Arrangement {
                beat: 0.0,
                bus: None,
                count_in: None,
            },
        );
        assert_eq!(
            result.err().as_deref(),
            Some("All armed audio inputs are switched off.")
        );
        assert!(scratch.path().read_dir().unwrap().next().is_none());
    }

    #[test]
    fn arrangement_internal_bus_rejects_distinct_or_unavailable_sources() {
        use ndms_project::ProjectDocument;

        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[
                        {"type":0,"armed":true,"recordInput":-1},
                        {"type":0,"armed":true,"recordInput":2},
                        {"type":0,"armed":true,"recordInput":0}
                    ]
                }))
                .unwrap(),
        );
        let primary = Settings::default();
        assert!(!has_armed_hardware(&session, &primary));
        assert_eq!(
            arrangement_bus(&session, &primary),
            Ok(Some(NodeId::Master))
        );
        let multi = Settings {
            multi_audio_routes: true,
            ..primary
        };
        assert!(has_armed_hardware(&session, &multi));
        assert_eq!(
            arrangement_bus(&session, &multi),
            Err("A take can record only one distinct internal bus.")
        );
        assert!(audio_source(&json!({"recordInput":2}), 0, 3).is_err());
        assert!(audio_source(&json!({"recordInput":5}), 1, 3).is_err());
    }

    #[test]
    fn arrangement_internal_bus_rejects_conflicting_project_loop_before_arming() {
        use crate::record::{Phase, RecordingAction};
        use eframe::egui::Context;
        use ndms_project::ProjectDocument;

        let ctx = Context::default();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "transport":{"loopOn":true,"loopStart":4,"loopEnd":8},
                "tracks":[
                    {"type":0,"armed":true,"recordInput":-1},
                    {"type":0,"armed":true,"recordInput":0}
                ]
            }))
            .unwrap();
        let mut app = crate::Desktop::empty(None, Vec::new());
        app.workspace = Some(crate::Workspace::new(document, &ctx, false));
        app.playback.beat = 6.0;
        for (punch, takes) in [(true, false), (false, true), (true, true)] {
            app.recording.settings.punch_enabled = punch;
            app.recording.settings.loop_enabled = takes;
            app.recording_action(RecordingAction::Start, &ctx);
            assert!(matches!(app.recording.phase, Phase::Idle));
            assert!(
                app.recording
                    .message
                    .as_deref()
                    .unwrap()
                    .contains("Turn off the project loop"),
            );
        }
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(
            arrangement_bus(session, &Settings::default()),
            Ok(Some(NodeId::Master))
        );
    }

    #[test]
    fn f0901_output_loss_before_the_first_ui_tick_keeps_rendered_bus_frames() {
        use crate::record::{Phase, RecordingAction, stepped::SteppedClock};
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_project::ProjectDocument;

        let ctx = Context::default();
        let scratch = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120},
                "tracks": [{"type": 0, "armed": true, "recordInput": -1}]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(scratch.path().to_owned());
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.beat = 1.0;
        app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
        assert!(app.playback.playing, "{:?}", app.recording.message);
        let (_, first_beat) = app
            .recording
            .arrangement_parameter_position()
            .expect("a zero-bar start accepts controls before the first UI tick");
        assert!(first_beat >= 1.0);
        clock.render(1);
        assert!(app.playback.input_clock().unwrap().1 >= 24_512);
        app.playback.replace_project();
        drop(clock);
        while app.recording.capturing() {
            app.recording_tick(&ctx);
            std::thread::yield_now();
        }
        let Phase::Review(review) = &app.recording.phase else {
            panic!("lost the first rendered block: {:?}", app.recording.message);
        };
        assert!(review.report.problem.is_some());
        let [take] = review.recording.takes() else {
            panic!("expected one interrupted take");
        };
        assert_eq!(take.start_frame, 24_000);
        assert!(take.frame_count >= 512);
        assert_eq!(take.audio[0].missing_frames, 0);
        assert!(!app.playback.playing);
        assert_eq!(app.playback.beat, 1.0);
    }

    #[test]
    fn arrangement_internal_bus_stop_reports_playback_failure_and_retains_the_prefix() {
        use crate::record::Phase;
        use eframe::egui::Context;
        use ndms_engine::Renderer;
        use ndms_project::ProjectDocument;

        let ctx = Context::default();
        let scratch = tempfile::tempdir().unwrap();
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[{"type":0,"armed":true,"recordInput":-1}]
                }))
                .unwrap(),
        );
        let expected = [
            (None, false, None),
            (Some("WAV read failed."), false, Some("WAV read failed.")),
            (None, true, Some("OutputClosed")),
        ];
        for (playback_error, close_output, report) in expected {
            let mut app = crate::Desktop::empty(None, Vec::new());
            app.playback.error = playback_error.map(str::to_owned);
            let origin = Origin::from_session(&session);
            let stamp = GraphStamp {
                generation: origin.stamp.generation,
                revision: origin.stamp.revision,
            };
            let rate = 48_000;
            let (mut control, mut output) =
                ndms_realtime::connect(Renderer::prepare(session.document(), rate).unwrap(), stamp);
            let tap = control
                .start_bus_capture(stamp, NodeId::Master, 128)
                .unwrap();
            let (capture, _) = Capture::start(
                scratch.path(),
                origin,
                &session,
                &Settings::default(),
                None,
                Target::Arrangement {
                    beat: 0.0,
                    bus: Some((rate, tap)),
                    count_in: None,
                },
            )
            .unwrap();
            app.recording.phase = Phase::Capturing(Box::new(capture));
            control.play();
            output.process(&mut [[0.0; 2]; 16]);
            control.stop();
            if close_output {
                drop(output);
            } else {
                output.process(&mut []);
            }

            app.recording_tick(&ctx);
            app.finish_take(&ctx);
            let Phase::Review(review) = &app.recording.phase else {
                panic!("expected the recorded prefix to be available for review");
            };
            match report {
                Some(reason) => assert!(review.report.problem.as_deref().unwrap().contains(reason)),
                None => assert!(review.report.problem.is_none()),
            }
            let [take] = review.recording.takes() else {
                panic!("expected one take");
            };
            assert_eq!(take.frame_count, 16);
            assert_eq!(take.audio[0].missing_frames, 0);
        }
    }

    #[test]
    fn punch_and_loop_are_mapped_from_the_same_playhead_frame_clock() {
        let tempo = TempoMap::constant(120.0).unwrap();
        let mut settings = Settings {
            punch_enabled: true,
            punch_in: 1.0,
            punch_out: 9.0,
            loop_enabled: true,
            loop_beats: 4.0,
            ..Settings::default()
        };
        let frames = range(&tempo, 48_000, 8.0, &settings, &Value::Null).unwrap();
        assert_eq!(frames.start, 192_000);
        assert_eq!(frames.punch_in, Some(216_000));
        assert_eq!(frames.punch_out, Some(408_000));
        assert_eq!(frames.loop_frames, Some(96_000));
        settings.punch_out = 1.0;
        assert!(range(&tempo, 48_000, 8.0, &settings, &Value::Null).is_err());
    }

    #[test]
    fn f0700_desktop_mode_action_replaces_only_from_the_next_transport_wrap() {
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_midi::{MidiEvent, MidiEventKind};
        use ndms_project::ProjectDocument;

        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120, "loopOn": true},
                "tracks": [{"type": 1, "armed": true, "midiClips": [{
                    "startBeat": 0.0, "lengthBeats": 4.0,
                    "notes": [{"pitch": 36, "start": 0.0, "length": 0.25, "velocity": 0.8}]
                }]}]
            }))
            .unwrap();
        let mut app = Desktop::empty(Some(root.path()), Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let origin = Origin::from_session(session);
        let rate = 48_000;
        let pass = 96_000;
        let span = range(
            &session.playback_tempo().unwrap(),
            rate,
            0.0,
            &Settings::default(),
            &session.document().manifest()["transport"],
        )
        .unwrap();
        let (mut input, recorder) = open(
            root.path(),
            RecordingConfig {
                generation: origin.stamp.generation,
                sample_rate: rate,
                start_frame: span.start,
                punch_in: span.punch_in,
                punch_out: span.punch_out,
                loop_frames: span.loop_frames,
                project_loop: span.project_loop,
                audio_queue_frames: 0,
                event_queue_capacity: 32,
                audio: vec![],
                midi: vec![MidiRoute {
                    track: 0,
                    mode: MidiMode::Overdub,
                }],
                session_slots: false,
            },
            origin.manual_bpm,
        )
        .unwrap();
        let generation = origin.stamp.generation;
        app.recording.phase = super::super::Phase::Capturing(Box::new(Capture {
            origin,
            recorder,
            input: None,
            bus: None,
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            midi: None,
            rate,
            span,
            parameter_tempo: None,
            parameter_writes: BTreeMap::new(),
            automation_history: None,
            parameter_lap: None,
            arrangement_beat: Some(0.0),
            count_in: None,
            count_in_waiting: false,
            rolling: None,
            delay: 0,
            now: pass + 100,
            stop: None,
            report: CaptureReport::default(),
            session: None,
            monitoring: false,
            tempo: Default::default(),
            edits: Default::default(),
            placement: None,
        }));
        app.dispatch(
            Action::Recording(super::super::RecordingAction::SetLoopMode { replace: true }),
            &ctx,
        );
        assert!(app.recording.loop_record_replace());

        let events = [(10_000, 60), (pass + 10_000, 61), (2 * pass + 10_000, 62)]
            .into_iter()
            .flat_map(|(position, pitch)| {
                let event = |offset, kind| MidiEvent {
                    frame_offset: (position + offset) as u32,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind,
                };
                let note_id = u64::from(pitch);
                [
                    event(
                        0,
                        MidiEventKind::NoteOn {
                            note_id,
                            pitch,
                            velocity: 0.8,
                        },
                    ),
                    event(
                        1_000,
                        MidiEventKind::NoteOff {
                            note_id,
                            pitch,
                            velocity: 0,
                        },
                    ),
                ]
            })
            .collect::<Vec<_>>();
        assert_eq!(input.midi.push(generation, 0, &events), events.len());

        let super::super::Phase::Capturing(mut capture) = std::mem::take(&mut app.recording.phase)
        else {
            panic!("capture should remain active")
        };
        capture.now = 4 * pass;
        capture.request_stop();
        assert!(capture.tick());
        let finished = capture.stop_streams().finish();
        let take = finished.recording.unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        let path = root.path().join("desktop-loop.nota");
        take.commit(session, session.stamp(), &path).unwrap();
        let document = ProjectDocument::open(&path).unwrap();
        let notes = document.manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        let mut pitches = notes
            .iter()
            .map(|note| note["pitch"].as_u64().unwrap())
            .collect::<Vec<_>>();
        pitches.sort_unstable();
        assert_eq!(pitches, [36, 62]);
    }

    #[test]
    fn arrangement_capture_clock_uses_the_project_loop() {
        let tempo = TempoMap::constant(120.0).unwrap();
        let settings = Settings::default();
        let transport = json!({"loopOn": true, "loopStart": 4.0, "loopEnd": 8.0});
        for (cue, expected_start) in [(2.0, 48_000), (6.0, 144_000)] {
            let frames = range(&tempo, 48_000, cue, &settings, &transport).unwrap();
            assert_eq!(frames.start, expected_start);
            assert_eq!(frames.loop_frames, Some(96_000));
            let region = frames.project_loop.unwrap();
            assert_eq!(region.start_frame, 96_000);
            assert_eq!(region.audio_first_frame, 144_000);
        }
        let frames = range(&tempo, 48_000, 9.0, &settings, &transport).unwrap();
        assert_eq!(frames.start, 216_000);
        assert!(frames.project_loop.is_none());
        assert_eq!(frames.loop_frames, None);
    }

    #[test]
    fn three_recorded_loop_takes_can_each_be_selected_and_played() {
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_engine::Renderer;
        use ndms_project::ProjectDocument;
        use ndms_session::Command;

        let scratch = tempfile::tempdir().unwrap();
        let rate = 48_000;
        let pass_frames = 512;
        let impulses = [150, 255, 352];
        let samples = [[0.25, 0.0], [0.5, 0.0], [-0.75, 0.0]];
        let document = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0,"pan":-1}]}))
            .unwrap();
        let source = ProjectSession::new(document);
        let generation = source.stamp().generation;
        let (mut input, recorder) = open(
            scratch.path(),
            RecordingConfig {
                generation,
                sample_rate: rate,
                start_frame: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: Some(pass_frames as u64),
                project_loop: None,
                audio: vec![AudioRoute {
                    track: 0,
                    channels: 2,
                    source: Source::Internal,
                }],
                midi: vec![],
                session_slots: false,
                audio_queue_frames: pass_frames * 3,
                event_queue_capacity: 8,
            },
            None,
        )
        .unwrap();
        let mut pcm = vec![[0.0; 2]; pass_frames * 3];
        for (index, (offset, sample)) in impulses.into_iter().zip(samples).enumerate() {
            pcm[index * pass_frames + offset] = sample;
        }
        assert_eq!(input.audio[0].push(generation, 0, &pcm), pcm.len());
        let recording = recorder.finish(pcm.len() as u64).unwrap();

        let path = scratch.path().join("loop-takes.nota");
        recording.commit(&source, source.stamp(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        let [first, second, third] = reopened.manifest()["tracks"][0]["takes"]
            .as_array()
            .unwrap()
            .as_slice()
        else {
            panic!("expected exactly three recorded takes");
        };
        let take_ids = [first, second, third].map(|take| take["id"].as_i64().unwrap() as i32);

        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(reopened, &ctx, false));
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        for index in [0, 1, 2, 0] {
            let take_id = take_ids[index];
            let session = &app.workspace.as_ref().unwrap().session;
            app.dispatch(
                Action::PanelCommands(
                    session.stamp(),
                    vec![Command::SelectAudioTake { track, take_id }],
                ),
                &ctx,
            );
            let session = &app.workspace.as_ref().unwrap().session;
            assert_eq!(
                session.document().manifest()["tracks"][0]["audioClips"][0]["takeId"],
                take_id
            );
            let stamp = session.stamp();
            let (mut control, mut endpoint) = ndms_realtime::connect(
                Renderer::prepare(session.document(), rate).unwrap(),
                GraphStamp {
                    generation: stamp.generation,
                    revision: stamp.revision,
                },
            );
            control.play();
            let mut output = vec![[0.0; 2]; pass_frames];
            for block in output.chunks_mut(128) {
                endpoint.process(block);
            }
            let sounding: Vec<_> = output
                .into_iter()
                .enumerate()
                .filter(|&(_, frame)| frame != [0.0; 2])
                .collect();
            assert_eq!(
                sounding,
                [(impulses[index], samples[index])],
                "selected take {take_id}"
            );
        }
    }

    #[test]
    fn arrangement_retry_retains_the_prior_take_if_restart_fails() {
        use eframe::egui::Context;
        use ndms_midi::{MidiEvent, MidiEventKind};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.nota");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(
            path.join("project.json"),
            br#"{"formatVersion":39,"transport":{"bpm":120},"tracks":[{"type":1,"armed":false}]}"#,
        )
        .unwrap();
        let ctx = Context::default();
        let mut app =
            crate::Desktop::initialize(&ctx, vec![], Some(path), None, Default::default());
        let prior = root.path().join("before-recording.nota");
        assert!(app.save_to(&ctx, &prior, false));
        let before_recording = ndms_history::read_history(&prior).unwrap();
        assert_eq!(before_recording.versions.len(), 1);
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let origin = Origin::from_session(session);
        let (mut stream, recorder) = open(
            root.path(),
            RecordingConfig {
                generation: stamp.generation,
                sample_rate: 48_000,
                start_frame: 24_000,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
                audio: vec![],
                midi: vec![MidiRoute {
                    track: 0,
                    mode: MidiMode::Overdub,
                }],
                session_slots: false,
                audio_queue_frames: 0,
                event_queue_capacity: 8,
            },
            origin.manual_bpm,
        )
        .unwrap();
        let note = MidiEvent {
            track: 0,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: MidiEventKind::NoteOn {
                note_id: 1,
                pitch: 61,
                velocity: ndms_midi::normalized_velocity(100),
            },
        };
        assert_eq!(stream.midi.push(stamp.generation, 24_200, &[note]), 1);
        let journal = recorder.directory().to_owned();
        app.recording.phase = super::super::Phase::Capturing(Box::new(Capture {
            origin,
            recorder,
            input: None,
            bus: None,
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            midi: None,
            rate: 48_000,
            span: Range {
                start: 24_000,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
            },
            parameter_tempo: None,
            parameter_writes: BTreeMap::new(),
            automation_history: None,
            parameter_lap: None,
            arrangement_beat: Some(1.0),
            count_in: None,
            count_in_waiting: false,
            rolling: None,
            delay: 0,
            now: 25_000,
            stop: None,
            report: CaptureReport::default(),
            session: None,
            monitoring: false,
            tempo: Default::default(),
            edits: Default::default(),
            placement: None,
        }));
        app.recording.recovery_root = Some(root.path().to_owned());
        app.retry_take(None);
        app.finish_take(&ctx);

        let super::super::Phase::Review(review) = &app.recording.phase else {
            panic!("failed restart must leave the old take available for review");
        };
        assert_eq!(review.recording.directory(), journal);
        assert_eq!(review.recording.takes().len(), 1);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        assert!(journal.join("stop.json").is_file());

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use super::super::{Phase, Saved};
            let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
                unreachable!()
            };
            let destination = root.path().join("take.nota");
            let plain = root.path().join("take-no-history.nota");
            review.save_to(&plain, false).unwrap();
            assert_eq!(
                ndms_history::read_history(&plain).unwrap(),
                before_recording
            );
            let document = review.save_to(&destination, true);
            let recorded = ndms_history::read_history(&destination).unwrap();
            assert_eq!(recorded.versions.len(), 2);
            assert_ne!(recorded.head, before_recording.head);
            assert!(document.is_ok(), "{:?}", document.err());
            app.finish_recording_save(&ctx, Saved { review, document });
            assert_eq!(
                app.path(),
                Some(destination.canonicalize().unwrap().as_path())
            );
            let workspace = app.workspace.as_mut().unwrap();
            assert!(workspace.working_copy.is_some());
            workspace.session.undo(workspace.session.stamp()).unwrap();
            assert!(
                app.save_current(&ctx),
                "{}",
                app.notice.as_ref().unwrap().message
            );
            assert!(!app.dirty());
            assert_eq!(
                ndms_history::read_history(&prior).unwrap(),
                before_recording
            );
            let undone = ndms_history::read_history(&destination).unwrap();
            assert_eq!(undone.versions.len(), 3);
            assert_eq!(undone.versions.last().unwrap().parent, recorded.head);
            let restored = root.path().join("take-restored.nota");
            let take = ndms_history::checkout_version(
                &destination,
                recorded.head.as_deref().unwrap(),
                &restored,
            )
            .unwrap();
            assert_eq!(
                take.manifest()["tracks"],
                ndms_project::ProjectDocument::open(&plain)
                    .unwrap()
                    .manifest()["tracks"]
            );
        }
    }

    #[test]
    fn short_session_sample_replaces_the_full_launch_range_and_undo_restores_the_old_audio() {
        use ndms_engine::{Renderer, SessionTransition};
        use ndms_media::Audio;
        use ndms_project::ProjectDocument;
        use ndms_session::ClipKind;

        let scratch = tempfile::tempdir().unwrap();
        let render = |document: &ProjectDocument| {
            let mut renderer = Renderer::prepare(document, 48_000).unwrap();
            let mut pcm = vec![[0.; 2]; 96_000];
            renderer.process_offline(&mut pcm).unwrap();
            pcm
        };
        for (name, frames) in [
            ("before.wav", vec![[0.25, -0.25]; 96_000]),
            ("short.wav", vec![[-0.5, 0.5]; 6_000]),
        ] {
            Audio {
                sample_rate: 48_000,
                frames,
            }
            .write_wav(&scratch.path().join(name))
            .unwrap();
        }
        let source = ProjectDocument::new()
            .with_asset_roots(&[scratch.path().to_owned()])
            .unwrap()
            .with_manifest(
                json!({"formatVersion":39,"transport":{"bpm":120},"sceneCount":1,
                "tracks":[{"type":0,"audioClips":[{"sample":"before.wav","active":true,
                    "clipSourceId":14,"startBeat":0,"sourceOffsetFrames":0,"lengthFrames":96000}],
                    "sessionSlots":[{"scene":0,"name":"short","lengthBeats":2,
                    "audio":{"sample":"short.wav","lengthFrames":6000,"sourceOffsetFrames":0}}]}]}),
            )
            .unwrap();
        let before = render(&source);
        let mut draft = ProjectSession::new(source);
        let track = draft.track_id(0).unwrap();
        let original = draft.clip_id(track, ClipKind::Audio, 0).unwrap();
        let origin = Origin::from_session(&draft);
        let stamp = GraphStamp {
            generation: origin.stamp.generation,
            revision: origin.stamp.revision,
        };
        let mut capture =
            Capture::start_session(&scratch.path().join("spool"), origin, 48_000, 0, 0).unwrap();
        for (sequence, frame, started) in [(1, 24000, true), (2, 72000, false)] {
            capture.session_event(SessionEvent {
                sequence,
                stamp,
                kind: SessionEventKind::Transition(SessionTransition {
                    capture: None,
                    track: 0,
                    scene: 0,
                    frame,
                    started,
                }),
            });
        }
        capture.session_position(Some((48_000, 96_000)), Some(0));
        capture.request_stop();
        assert!(capture.tick());
        let finished = capture.stop_streams().finish();
        let recording = finished.recording.unwrap();
        let path = scratch.path().join("performed.nota");
        let (saved, pass) = recording
            .save_for_adoption(&draft, draft.stamp(), &path)
            .unwrap();
        let after = draft
            .adopt_recorded_pass(finished.origin.stamp, saved, &pass)
            .unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        let clips = reopened.manifest()["tracks"][0]["audioClips"]
            .as_array()
            .unwrap();
        assert_eq!(clips.len(), 3);
        assert_eq!(
            pass.played_clips().collect::<Vec<_>>(),
            [(0, ClipKind::Audio, 1)]
        );
        assert_eq!(clips[0]["clipSourceId"], 14);
        assert_eq!(clips[2]["clipSourceId"], 14);
        assert_eq!(clips[0]["lengthFrames"], 24_000);
        assert_eq!(clips[2]["sourceOffsetFrames"].as_f64(), Some(72_000.));
        assert_eq!(clips[2]["lengthFrames"], 24_000);
        let pcm = render(&reopened);
        assert_eq!(pcm[12_000], before[12_000]);
        assert!(pcm[12_000][0] > 0.1 && pcm[27_000][0] < -0.1);
        assert!(pcm[31_000..71_000].iter().all(|frame| *frame == [0.; 2]));
        assert_eq!(pcm[80_000], before[80_000]);
        let undone = draft.undo(after).unwrap();
        assert_eq!(draft.clip_id(track, ClipKind::Audio, 0), Some(original));
        assert_eq!(render(draft.document()), before);
        draft.redo(undone).unwrap();
        assert_eq!(render(draft.document()), pcm);
    }

    #[test]
    fn native_session_transitions_can_be_saved_after_a_conflict() {
        use ndms_engine::SessionTransition;
        use ndms_project::ProjectDocument;
        use ndms_session::{Command, TrackKind};

        let scratch = tempfile::tempdir().unwrap();
        let mut draft = ProjectSession::new(ProjectDocument::new());
        draft
            .apply(
                draft.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "Session track".into(),
                }],
            )
            .unwrap();
        let mut manifest = draft.document().manifest().clone();
        manifest["tracks"][0]["sessionSlots"] = json!([{
            "scene": 0,
            "lengthBeats": 1.0,
            "notes": [{"pitch": 64, "start": 0, "length": 0.01}]
        }]);
        let mut draft = ProjectSession::new(draft.document().with_manifest(manifest).unwrap());
        let track = draft.track_id(0).unwrap();
        draft
            .apply(
                draft.stamp(),
                &[Command::RenameTrack {
                    track,
                    name: "Unsaved name".into(),
                }],
            )
            .unwrap();
        let origin = Origin::from_session(&draft);
        let stamp = GraphStamp {
            generation: origin.stamp.generation,
            revision: origin.stamp.revision,
        };
        let mut capture =
            Capture::start_session(&scratch.path().join("recordings"), origin, 48_000, 100, 0)
                .unwrap();
        capture.session_event(SessionEvent {
            sequence: 10,
            stamp,
            kind: SessionEventKind::Transition(SessionTransition {
                capture: None,
                track: 0,
                scene: 0,
                frame: 200,
                started: true,
            }),
        });
        capture.session_position(Some((48_000, 1_200)), Some(0));
        capture.request_stop();
        assert!(capture.tick());
        let finished = capture.stop_streams().finish();
        let recording = finished.recording.unwrap();
        assert!(recording.directory().is_dir());
        let existing = scratch.path().join("exists.nota");
        std::fs::create_dir(&existing).unwrap();
        assert!(recording.commit(&draft, draft.stamp(), &existing).is_err());
        assert!(recording.directory().is_dir());
        let dest = scratch.path().join("recorded.nota");
        let recorded = recording.commit(&draft, draft.stamp(), &dest).unwrap();
        draft
            .commit_recorded_bundle(finished.origin.stamp, recorded)
            .unwrap();
        assert!(!draft.is_dirty());
        let reopened = ProjectDocument::open(&dest).unwrap();
        let node = &reopened.manifest()["tracks"][0];
        assert_eq!(node["name"], "Unsaved name");
        let clip = &node["midiClips"][0];
        let start = clip["startBeat"].as_f64().unwrap();
        let length = clip["lengthBeats"].as_f64().unwrap();
        let tempo = TempoMap::from_manifest(reopened.manifest()).unwrap();
        assert_eq!(tempo.beat_to_frame(start, 48_000), 200);
        assert_eq!(tempo.beat_to_frame(start + length, 48_000), 1_200);
    }

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    #[test]
    fn f0876_only_an_optional_session_clock_can_fall_back_to_input_rate() {
        assert!(!super::use_output_clock(44_100, 48_000, 0, false).unwrap());
        assert!(super::use_output_clock(48_000, 48_000, 0, false).unwrap());
        assert!(super::use_output_clock(44_100, 48_000, 1, false).is_err());
        assert!(super::use_output_clock(44_100, 48_000, 0, true).is_err());
    }

    #[test]
    fn f0876_normal_recording_captures_late_launch_and_project_loop_laps() {
        use crate::record::{Phase, RecordingAction, stepped::SteppedClock};
        use crate::studio::StudioPlayback;
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_project::ProjectDocument;
        use ndms_recording::Recording;

        for (start_stopped, delay_launch, loop_on, wrap) in [
            (true, false, false, false),
            (true, true, false, false),
            (false, false, true, false),
            (false, false, true, true),
            (false, true, true, true),
        ] {
            let ctx = Context::default();
            let scratch = tempfile::tempdir().unwrap();
            let project = ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39, "sceneCount": 1,
                    "transport": {"bpm": 120, "loopOn": loop_on, "loopStart": 1.0, "loopEnd": 2.0},
                    "session": {"launchQuant": 0},
                    "tracks": [{
                        "type": 1, "armed": true, "instrument": {"kind": 0},
                        "sessionSlots": [{
                            "scene": 0, "lengthBeats": 4.0, "notes": [
                                {"pitch": 60, "start": 0.12, "length": 0.1, "velocity": 0.8},
                                {"pitch": 67, "start": 1.75, "length": 0.1, "velocity": 0.8},
                                {"pitch": 72, "start": 2.12, "length": 0.1, "velocity": 0.8}
                            ]
                        }]
                    }]
                }))
                .unwrap();
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(project, &ctx, false));
            app.recording.recovery_root = Some(scratch.path().to_owned());
            app.recording.settings.gamepad = true;
            let session = &app.workspace.as_ref().unwrap().session;
            let track = session.track_id(0).unwrap();
            let mut clock = SteppedClock::connect(&mut app);
            if !start_stopped {
                app.playback.play_recording_test_clock();
                clock.step();
            }
            app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
            assert!(
                app.recording.session_capture(),
                "{:?}",
                app.recording.message
            );
            if delay_launch {
                assert!(app.playback.playing);
                clock.run_until(&mut app, "beat 0.25", |app| {
                    app.recording_tick(&ctx);
                    assert!(app.recording.session_capture());
                    app.playback.input_clock().unwrap().1 >= 6_000
                });
            }
            app.dispatch(
                Action::Studio(StudioPlayback::LaunchSlot { track, scene: 0 }),
                &ctx,
            );
            let mut earlier_start = None;
            clock.run_until(&mut app, "the launched clip", |app| {
                app.recording_tick(&ctx);
                let clips = app
                    .recording
                    .session_clips(&app.workspace.as_ref().unwrap().session);
                if wrap {
                    if let Some(later) = clips.iter().find(|clip| {
                        (clip.span.start_beat - 1.0).abs() < 1e-6
                            && clip.span.phase + clip.span.end_beat - clip.span.start_beat >= 2.30
                    }) {
                        let earlier = clips.iter().find(|clip| clip.span.end_beat == 2.0).unwrap();
                        assert!((later.span.phase - (2.0 - earlier.span.start_beat)).abs() < 1e-6);
                        earlier_start = Some(earlier.span.start_beat);
                        return true;
                    }
                } else if let Some(clip) = clips
                    .iter()
                    .find(|clip| clip.span.end_beat - clip.span.start_beat > 0.25)
                {
                    if delay_launch {
                        assert!(clip.span.start_beat >= 0.25);
                    }
                    return true;
                }
                false
            });
            app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
            // The gamepad was silent past the stop frame.
            let sampled = ndms_io::midi_host_time() + 60_000_000_000;
            clock.run_until(&mut app, "the finished take", |app| {
                app.recording
                    .record_gamepad_notes(sampled, Vec::new(), false);
                app.recording_tick(&ctx);
                !app.recording.capturing()
            });
            let Phase::Review(review) = &app.recording.phase else {
                panic!("expected take review: {:?}", app.recording.message);
            };
            assert!(
                review.report.problem.is_none(),
                "{:?}",
                review.report.problem
            );
            let mut recovered = ndms_recording::recover(review.recording.directory()).unwrap();
            assert_eq!(recovered.takes().len(), if wrap { 2 } else { 1 });
            let session = ProjectSession::new(review.origin.document.clone());
            let landed = &app.workspace.as_ref().unwrap().session;
            assert!(landed.is_dirty(), "{:?}", app.recording.message);
            assert_eq!(
                landed.document().manifest(),
                recovered
                    .prepare_for_adoption(&session, session.stamp())
                    .unwrap()
                    .0
                    .manifest()
            );
            let check_clip = |recording: &Recording, pitch, earlier_start: Option<f64>| {
                let (placed, _) = recording
                    .prepare_for_adoption(&session, session.stamp())
                    .unwrap();
                let clips = crate::song::array(&placed.manifest()["tracks"][0]["midiClips"]);
                let latest = usize::from(earlier_start.is_some_and(|start| start < 1.0 - 1e-6));
                assert_eq!(
                    clips.len(),
                    latest + 1 + usize::from(earlier_start.is_some())
                );
                let clip = &clips[latest];
                let note = crate::song::array(&clip["notes"])
                    .iter()
                    .find(|note| note["pitch"] == pitch)
                    .unwrap_or_else(|| {
                        panic!("missing pitch {pitch}, start {earlier_start:?}, clip {clip}")
                    });
                let expected = earlier_start.unwrap_or_default() + 0.12;
                assert!((note["start"].as_f64().unwrap() - expected).abs() < 1e-6);
                assert!((note["length"].as_f64().unwrap() - 0.1).abs() < 1e-6);
                if let Some(earlier_start) = earlier_start {
                    if latest > 0 {
                        let prefix = &clips[0];
                        let start = prefix["startBeat"].as_f64().unwrap();
                        assert!((start - earlier_start).abs() < 1e-6);
                        assert_eq!(start + prefix["lengthBeats"].as_f64().unwrap(), 1.0);
                    }
                    let tail = &clips[latest + 1];
                    let start = tail["startBeat"].as_f64().unwrap();
                    assert_eq!(clip["startBeat"], 1.0);
                    assert_eq!(start, 1.0 + clip["lengthBeats"].as_f64().unwrap());
                    assert_eq!(start + tail["lengthBeats"].as_f64().unwrap(), 2.0);
                    let onset = earlier_start + 1.75;
                    let (part, beat) = if onset < 2.0 {
                        (tail, onset)
                    } else {
                        (clip, onset - 1.0)
                    };
                    let note = crate::song::array(&part["notes"])
                        .iter()
                        .find(|note| note["pitch"] == 67)
                        .expect("note on the correct lap");
                    let position =
                        part["startBeat"].as_f64().unwrap() + note["start"].as_f64().unwrap();
                    assert!((position - beat).abs() < 1e-6);
                }
            };
            if wrap {
                check_clip(&recovered, 72, Some(earlier_start.unwrap()));
                recovered.select_take(0).unwrap();
            }
            check_clip(&recovered, 60, None);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    #[test]
    fn f0876_regular_recording_lands_session_audio_midi_and_automation_in_one_undo() {
        use crate::record::{
            Phase, RecordingAction, Saved,
            stepped::{SteppedClock, host_time},
        };
        use crate::studio::StudioPlayback;
        use crate::{Action, Desktop, Workspace};
        use eframe::egui::Context;
        use ndms_media::Audio;
        use ndms_midi::MidiEventKind;
        use ndms_project::ProjectDocument;
        use ndms_session::Command;

        for armed in [false, true] {
            let ctx = Context::default();
            crate::theme::install_offscreen(&ctx, false);
            let scratch = tempfile::tempdir().unwrap();
            Audio {
                sample_rate: 48_000,
                frames: vec![[0.125, -0.0625]; 48_000],
            }
            .write_wav(&scratch.path().join("tone.wav"))
            .unwrap();
            let project = ProjectDocument::new()
                .with_asset_roots(&[scratch.path().to_owned()])
                .unwrap()
                .with_manifest(json!({
                    "formatVersion":39, "transport":{"bpm":120}, "sceneCount":2,
                    "session":{"launchQuant":0},
                    "tracks":[
                        {"type":0,"sessionSlots":[{"scene":0,"name":"Signal",
                            "lengthBeats":2,"audio":{"sample":"tone.wav","lengthFrames":48000}}]},
                        {"type":1,"armed":armed,"instrument":{"kind":0},"sessionSlots":[
                            {"scene":1,"name":"Pattern","lengthBeats":2,"notes":[
                                {"pitch":70,"start":0.0,"length":0.5,"velocity":0.8}
                            ]}]},
                        {"type":0,"armed":armed,"recordInput":-1}
                    ]
                }))
                .unwrap();
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(project, &ctx, false));
            app.recording.recovery_root = Some(scratch.path().to_owned());
            app.recording.settings.gamepad = armed;
            let session = &app.workspace.as_ref().unwrap().session;
            let stamp = session.stamp();
            let audio = session.track_id(0).unwrap();
            let midi = session.track_id(1).unwrap();
            let bus = session.track_id(2).unwrap();
            let mut clock = SteppedClock::connect(&mut app);
            app.playback.play_recording_test_clock();
            clock.step();
            app.playback
                .studio_action(
                    &app.workspace.as_ref().unwrap().session,
                    StudioPlayback::LaunchSlot {
                        track: audio,
                        scene: 0,
                    },
                )
                .unwrap();
            clock.run_until(&mut app, "the playing clip", |app| {
                app.playback
                    .slot_recording_clock(&app.workspace.as_ref().unwrap().session)
                    .is_some_and(|clock| clock.session_slots_active)
            });
            app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
            assert!(!app.recording.settings.session_slots);
            assert!(
                app.recording.session_capture(),
                "{:?}",
                app.recording.message
            );
            app.dispatch(
                Action::Studio(StudioPlayback::LaunchSlot {
                    track: midi,
                    scene: 1,
                }),
                &ctx,
            );
            let mut first_end = 0.0;
            clock.run_until(&mut app, "both recorded clips", |app| {
                app.recording_tick(&ctx);
                let session = &app.workspace.as_ref().unwrap().session;
                let clips = app.recording.session_clips(session);
                if clips.iter().any(|clip| clip.track == midi)
                    && let Some(clip) = clips.iter().find(|clip| clip.track == audio)
                {
                    first_end = clip.span.end_beat;
                    return true;
                }
                false
            });
            if armed {
                let now = host_time();
                app.recording.record_gamepad_notes(
                    now,
                    vec![(
                        now,
                        MidiEventKind::NoteOn {
                            pitch: 64,
                            velocity: 0.75,
                            note_id: 17,
                        },
                    )],
                    false,
                );
                app.dispatch(
                    Action::ControllerCommands(vec![Command::SetVolume {
                        track: bus,
                        value: 0.5,
                    }]),
                    &ctx,
                );
            }
            clock.run_until(&mut app, "a longer audio clip", |app| {
                app.recording_tick(&ctx);
                let session = &app.workspace.as_ref().unwrap().session;
                assert_eq!(session.stamp(), stamp);
                app.recording
                    .session_clips(session)
                    .iter()
                    .any(|clip| clip.track == audio && clip.span.end_beat > first_end + 0.04)
            });
            if armed {
                let now = host_time();
                app.recording.record_gamepad_notes(
                    now,
                    vec![(
                        now,
                        MidiEventKind::NoteOff {
                            pitch: 64,
                            velocity: 0,
                            note_id: 17,
                        },
                    )],
                    false,
                );
            }
            let painted = ctx.run(
                eframe::egui::RawInput {
                    screen_rect: Some(eframe::egui::Rect::from_min_size(
                        eframe::egui::Pos2::ZERO,
                        eframe::egui::vec2(900.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    eframe::egui::CentralPanel::default().show(ctx, |ui| {
                        let workspace = app.workspace.as_mut().unwrap();
                        let previews = app.recording.session_clips(&workspace.session);
                        workspace.arrangement.show(
                            ui,
                            &workspace.session,
                            &workspace.song,
                            &workspace.assets,
                            crate::arrangement::ArrangementTransport {
                                beat: 0.0,
                                playing: true,
                                recording: &[],
                                audio_recording: &[],
                                session_recording: &previews,
                                pending_audio_track: None,
                                mixer: Default::default(),
                            },
                            crate::record::live_midi::tests::TRACK_MENU,
                            &crate::mixer::CueOutput::Disabled,
                        );
                    });
                },
            );
            for title in ["Signal", "Pattern"] {
                assert!(painted.shapes.iter().any(|shape| matches!(&shape.shape,
                    eframe::egui::Shape::Text(text) if text.galley.text() == title
                )));
            }
            app.dispatch(Action::Studio(StudioPlayback::StopSlot(audio)), &ctx);
            if armed {
                app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
            } else {
                app.dispatch(Action::Stop, &ctx);
                clock.step();
                assert!(!app.playback.arrangement_callback_playing());
            }
            clock.run_until(&mut app, "the finished take", |app| {
                app.recording
                    .record_gamepad_notes(host_time(), Vec::new(), false);
                app.recording_tick(&ctx);
                !app.recording.capturing()
            });
            let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
                panic!("expected a take for review: {:?}", app.recording.message);
            };
            assert!(
                review.report.problem.is_none(),
                "{:?}",
                review.report.problem
            );
            let recovered = ndms_recording::recover(review.recording.directory()).unwrap();
            let session = ProjectSession::new(review.origin.document.clone());
            let (project, _) = recovered
                .prepare_for_adoption(&session, session.stamp())
                .unwrap();
            let landed = &app.workspace.as_ref().unwrap().session;
            assert!(landed.is_dirty(), "{:?}", app.recording.message);
            assert_eq!(landed.document().manifest(), project.manifest());
            let tracks = &project.manifest()["tracks"];
            assert_eq!(tracks[0]["audioClips"].as_array().unwrap().len(), 1);
            let has_note = |pitch| {
                crate::song::array(&tracks[1]["midiClips"])
                    .iter()
                    .flat_map(|clip| crate::song::array(&clip["notes"]))
                    .any(|note| note["pitch"] == pitch)
            };
            assert!(has_note(70));
            assert_eq!(has_note(64), armed);
            assert_eq!(!tracks[2]["audioClips"].is_null(), armed);
            assert_eq!(!tracks[2]["automation"].is_null(), armed);
            let path = scratch.path().join("performance.nota");
            let document = review.save_to(&path, false);
            app.finish_recording_save(&ctx, Saved { review, document });
            let reopened = ProjectDocument::open(&path).unwrap();
            let session = &mut app.workspace.as_mut().unwrap().session;
            assert_eq!(session.document().manifest(), reopened.manifest());
            let undo = session.undo(session.stamp()).unwrap();
            let tracks = &session.document().manifest()["tracks"];
            assert!(tracks[0]["audioClips"].is_null());
            assert!(tracks[1]["midiClips"].is_null());
            assert!(tracks[2]["audioClips"].is_null());
            assert!(tracks[2]["automation"].is_null());
            assert!(!session.can_undo());
            session.redo(undo).unwrap();
            assert_eq!(session.document().manifest(), reopened.manifest());
        }
    }

    #[test]
    fn queued_scene_recording_saves_playable_and_selectable_arrangement_clips() {
        record_queued_scene(None);
        record_queued_scene(Some(60.0));
    }

    fn record_queued_scene(tempo: Option<f64>) {
        use crate::arrangement::Selection;
        use eframe::egui::{self, accesskit};
        use ndms_engine::Renderer;
        use ndms_project::ProjectDocument;
        use ndms_realtime::connect;

        let scratch = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120},
                "sceneCount": 1,
                "session": {"launchQuant": 0.25, "scenes": [{"index": 0, "tempo": tempo}]},
                "tracks": [
                    {"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                        {"scene": 0, "name": "Recorded bass", "lengthBeats": 1,
                         "notes": [{"pitch": 48, "start": 0, "length": 0.2, "velocity": 0.8}]}
                    ]},
                    {"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                        {"scene": 0, "name": "Recorded lead", "lengthBeats": 1,
                         "notes": [{"pitch": 72, "start": 0, "length": 0.2, "velocity": 0.8}]}
                    ]}
                ]
            }))
            .unwrap();
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.enable_accesskit();
        let mut workspace = crate::Workspace::new(document, &ctx, false);
        let track = workspace.session.track_id(1).unwrap();
        workspace.arrangement.select(track);
        let origin = Origin::from_session(&workspace.session);
        let stamp = GraphStamp {
            generation: origin.stamp.generation,
            revision: origin.stamp.revision,
        };
        let (mut control, mut audio) = connect(
            Renderer::prepare(workspace.session.document(), 48_000).unwrap(),
            stamp,
        );
        control.play();
        audio.process(&mut [[0.0; 2]; 1_200]);
        let start = control.snapshot().position;
        let mut capture = Capture::start_session(
            &scratch.path().join("recordings"),
            origin,
            48_000,
            start,
            control.session_event_loss(),
        )
        .unwrap();
        capture.expect_session_snapshot(control.start_session_pass(stamp).unwrap());
        control.queue_scene(stamp, 0).unwrap();
        audio.process(&mut []);
        assert_eq!(control.snapshot().pending_scene_frame, Some(6_000));
        let mut heard = vec![[0.0; 2]; 10_800];
        audio.process(&mut heard);
        while let Some(event) = control.poll_session_event() {
            capture.session_event(event);
        }
        assert_eq!(control.snapshot().active_scene, Some(0));
        capture.session_position(
            Some((48_000, control.snapshot().position)),
            Some(control.session_event_loss()),
        );
        capture.request_stop();
        assert!(capture.tick());
        let finished = capture.stop_streams().finish();
        assert!(finished.report.problem.is_none());

        let destination = scratch.path().join("scene.nota");
        let (bundle, pass) = finished
            .recording
            .unwrap()
            .save_for_adoption(&workspace.session, finished.origin.stamp, &destination)
            .unwrap();
        let recorded_map = ndms_transport::TempoMap::from_manifest(bundle.manifest()).unwrap();
        assert_eq!(recorded_map.has_tempo_lane(), tempo.is_some());
        assert_eq!(recorded_map.bpm_at(0.2), 120.0);
        assert_eq!(recorded_map.bpm_at(0.25), tempo.unwrap_or(120.0));
        workspace
            .session
            .adopt_recorded_pass(finished.origin.stamp, bundle, &pass)
            .unwrap();
        workspace.refresh();
        workspace
            .arrangement
            .select_recorded(&workspace.session, &workspace.song, &pass);
        assert_eq!(
            workspace.arrangement.selection,
            Some(Selection {
                track,
                clip: Some(0)
            })
        );
        let selected = workspace
            .arrangement
            .consolidation_selection(&workspace.session, &workspace.song)
            .unwrap();
        assert_eq!(selected.tracks.len(), 2);
        assert!((selected.start - 0.25).abs() < 1e-6);
        assert_eq!(workspace.selected_track(), Some(track));

        let reopened = ProjectDocument::open(&destination).unwrap();
        let mut renderer = Renderer::prepare(&reopened, 48_000).unwrap();
        renderer.seek(start);
        let mut arranged = vec![[0.0; 2]; heard.len()];
        renderer.process_offline(&mut arranged).unwrap();
        assert!(heard[..4_800].iter().all(|sample| *sample == [0.0; 2]));
        assert!(
            heard[4_800..]
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.01)
        );
        let max_difference = heard
            .iter()
            .flatten()
            .zip(arranged.iter().flatten())
            .map(|(heard, arranged)| (heard - arranged).abs())
            .fold(0.0, f32::max);
        assert!(
            max_difference < 1e-6,
            "Session and Arrangement differ by {max_difference}"
        );

        let draw = |workspace: &mut crate::Workspace, events| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(940.0, 620.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        workspace.arrangement.show(
                            ui,
                            &workspace.session,
                            &workspace.song,
                            &workspace.assets,
                            (0., false),
                            crate::arrangement::add_track::TrackMenu {
                                language: crate::settings::Language::English,
                                recent: &[],
                            },
                            &crate::mixer::CueOutput::Disabled,
                        );
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        for (index, title) in ["Recorded bass", "Recorded lead"].into_iter().enumerate() {
            let clip = &workspace.song.tracks[index].clips[0];
            assert_eq!(clip.title, title);
            assert_eq!(clip.start, 0.25);
            assert_eq!(clip.end - clip.start, tempo.unwrap_or(120.0) / 480.0);
        }
        let tree = draw(&mut workspace, vec![]);
        let target = tree
            .nodes
            .iter()
            .find_map(|(id, node)| (node.label() == Some("Recorded lead")).then_some(*id))
            .expect("saved clip in Arrangement");
        draw(
            &mut workspace,
            vec![egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target,
                    data: None,
                },
            )],
        );
        assert_eq!(
            workspace.arrangement.selection,
            Some(Selection {
                track,
                clip: Some(0)
            })
        );
        workspace.session.undo(workspace.session.stamp()).unwrap();
        let restored = workspace.session.document().manifest();
        assert!(
            !ndms_transport::TempoMap::from_manifest(restored)
                .unwrap()
                .has_tempo_lane()
        );
        assert!(restored["tracks"][0]["midiClips"].is_null());
    }

    #[test]
    fn delayed_pass_start_captures_the_callback_boundary_and_all_64_scene_replacements() {
        for omit_step in [false, true] {
            let scratch = tempfile::tempdir().unwrap();
            let track = json!({"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                {"scene": 0, "lengthBeats": 4, "notes": [{"pitch": 60, "start": 0., "length": 2.}]},
                {"scene": 1, "lengthBeats": 4, "notes": [{"pitch": 64, "start": 0., "length": 2.}]}
            ]});
            let document = ndms_project::ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39, "transport": {"bpm": 120}, "sceneCount": 2,
                    "session": {"launchQuant": 0.5, "scenes": [
                        {"index": 0, "tempo": 90}, {"index": 1, "tempo": 100}
                    ]},
                    "tracks": vec![track; if omit_step {1} else {64}]
                }))
                .unwrap();
            let mut draft = ProjectSession::new(document);
            let origin = Origin::from_session(&draft);
            let stamp = GraphStamp {
                generation: origin.stamp.generation,
                revision: origin.stamp.revision,
            };
            let (mut control, mut audio) = ndms_realtime::connect(
                ndms_engine::Renderer::prepare(draft.document(), 48_000).unwrap(),
                stamp,
            );
            control.play();
            let previous = control.start_session_pass(stamp).unwrap();
            audio.process(&mut vec![[0.; 2]; 12_000]);
            drop(previous);
            while control.poll_session_event().is_some() {}
            let mut capture = Capture::start_session(
                &scratch.path().join("recordings"),
                origin,
                48_000,
                control.snapshot().position,
                control.session_event_loss(),
            )
            .unwrap();
            // The pending launch lands before the journal is armed at the next callback.
            control.queue_scene(stamp, 0).unwrap();
            audio.process(&mut vec![[0.; 2]; 4_000]);
            assert_eq!(control.snapshot().session_bpm, 90.);
            capture.expect_session_snapshot(control.start_session_pass(stamp).unwrap());
            audio.process(&mut []);
            while let Some(event) = control.poll_session_event() {
                assert!(!matches!(event.kind, SessionEventKind::Tempo(_)));
                capture.session_event(event);
            }
            assert_eq!(capture.span.start, 16_000);
            // The scene's 90 BPM puts sample 16,000 on beat 0.5 (Transport.h 47-59), which is a
            // launch boundary. Play on, so that the first scene is heard in the pass.
            audio.process(&mut vec![[0.; 2]; 4_000]);
            control.queue_scene(stamp, 1).unwrap();
            audio.process(&mut vec![[0.; 2]; 24_000]);
            assert_eq!(control.snapshot().session_bpm, 100.);
            assert_eq!(control.session_event_loss(), 0);
            let mut events = 0;
            while let Some(event) = control.poll_session_event() {
                events += 1;
                if !omit_step || !matches!(event.kind, SessionEventKind::Tempo(_)) {
                    capture.session_event(event);
                }
            }
            assert_eq!(events, if omit_step { 3 } else { 129 });
            capture.session_position(Some((48_000, control.snapshot().position)), Some(0));
            capture.request_stop();
            assert!(capture.tick());
            let directory = capture.directory().to_owned();
            let finished = capture.stop_streams().finish();
            let recovered = ndms_recording::recover(&directory);
            if omit_step {
                assert!(finished.report.problem.is_some());
                assert!(matches!(
                    finished.recording,
                    Err(RecordingError::EventLoss(_))
                ));
                assert!(matches!(recovered, Err(RecordingError::EventLoss(_))));
                continue;
            }
            assert!(finished.report.problem.is_none());
            let recording = finished.recording.unwrap();
            let recovered = recovered.unwrap();
            for pass in [&recording, &recovered] {
                let [take] = pass.takes() else {
                    panic!("one complete pass")
                };
                assert_eq!((take.start_frame, take.frame_count), (16_000, 28_000));
            }
            let (saved, opening) = recovered
                .commit_with_opening_tempo(
                    &draft,
                    draft.stamp(),
                    &scratch.path().join("recorded.nota"),
                )
                .unwrap();
            assert_eq!(opening, Some(90.));
            draft
                .commit_recorded_pass(draft.stamp(), saved, opening)
                .unwrap();
            let tracks = draft.document().manifest()["tracks"].as_array().unwrap();
            assert_eq!(tracks.len(), 64);
            for track in tracks {
                let clips = track["midiClips"].as_array().unwrap();
                assert_eq!(clips.len(), 2);
                assert_eq!(clips[0]["startBeat"], 0.5);
                assert_eq!(clips[1]["startBeat"], 1.);
                assert_eq!(clips[1]["notes"][0]["pitch"], 64);
            }
        }
    }

    #[test]
    fn session_pass_starts_after_an_already_queued_hosted_attach() {
        use ndms_engine::Renderer;
        use ndms_project::ProjectDocument;
        use ndms_realtime::connect;

        let scratch = tempfile::tempdir().unwrap();
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "sceneCount": 1,
                    "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                        {"scene": 0, "lengthBeats": 1, "notes": [{"pitch": 60, "length": 0.2}]}
                    ]}]
                }))
                .unwrap(),
        );
        let origin = Origin::from_session(&session);
        let stamp = GraphStamp {
            generation: origin.stamp.generation,
            revision: origin.stamp.revision,
        };
        let renderer = || Renderer::prepare(session.document(), 48_000).unwrap();
        let (mut control, mut audio) = connect(renderer(), stamp);
        control.play();
        control.queue_slot_immediate(stamp, 0, 0).unwrap();
        audio.process(&mut [[0.0; 2]; 64]);
        while control.poll_session_event().is_some() {}

        let attach = control.request_hosted_attach(stamp).unwrap();
        control.publish_hosted_attach(attach, renderer()).unwrap();
        let start = control.snapshot().position;
        let mut capture = Capture::start_session(
            scratch.path(),
            origin,
            48_000,
            start,
            control.session_event_loss(),
        )
        .unwrap();
        capture.expect_session_snapshot(control.start_session_pass(stamp).unwrap());
        audio.process(&mut [[0.0; 2]; 128]);
        while let Some(event) = control.poll_session_event() {
            capture.session_event(event);
        }
        capture.session_position(Some((48_000, start + 128)), Some(0));
        assert!(!capture.stopping());
        capture.request_stop();
        assert!(capture.tick());
        let finished = capture.stop_streams().finish();
        assert!(finished.report.problem.is_none());
        let recording = finished.recording.unwrap();
        let [take] = recording.takes() else {
            panic!("one complete pass")
        };
        assert_eq!((take.start_frame, take.frame_count), (start, 128));
    }

    #[test]
    fn live_session_clock_is_the_save_and_undo_baseline_for_a_clipless_pass() {
        use ndms_engine::Renderer;
        use ndms_project::ProjectDocument;
        use ndms_transport::TempoMap;

        let scratch = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new().with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "sceneCount": 3,
            "session": {"launchQuant": 0.5, "scenes": [
                {"index": 0, "tempo": 90}, {"index": 1, "tempo": 100}
            ]},
            "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                {"scene": 2, "lengthBeats": 1, "notes": [{"pitch": 60, "start": 0., "length": 0.2}]}
            ]}]
        })).unwrap();
        let mut draft = ProjectSession::new(document);
        let origin = Origin::from_session(&draft);
        let stamp = GraphStamp {
            generation: origin.stamp.generation,
            revision: origin.stamp.revision,
        };
        let (mut control, mut audio) =
            ndms_realtime::connect(Renderer::prepare(draft.document(), 48_000).unwrap(), stamp);
        control.play();
        control.queue_scene(stamp, 0).unwrap();
        audio.process(&mut vec![[0.; 2]; 16_000]);
        assert_eq!(control.snapshot().session_bpm, 90.);
        while control.poll_session_event().is_some() {}
        let mut capture = Capture::start_session(
            &scratch.path().join("recordings"),
            origin,
            48_000,
            control.snapshot().position,
            control.session_event_loss(),
        )
        .unwrap();
        capture.expect_session_snapshot(control.start_session_pass(stamp).unwrap());
        audio.process(&mut vec![[0.; 2]; 8_000]);
        control.queue_scene(stamp, 1).unwrap();
        audio.process(&mut vec![[0.; 2]; 32_000]);
        assert_eq!(control.snapshot().session_bpm, 100.);
        while let Some(event) = control.poll_session_event() {
            capture.session_event(event);
        }
        capture.session_position(
            Some((48_000, control.snapshot().position)),
            Some(control.session_event_loss()),
        );
        capture.request_stop();
        assert!(capture.tick());
        let finished = capture.stop_streams().finish();
        assert!(finished.report.problem.is_none());
        let destination = scratch.path().join("scenes.nota");
        let (bundle, opening) = finished
            .recording
            .unwrap()
            .commit_with_opening_tempo(&draft, finished.origin.stamp, &destination)
            .unwrap();
        assert_eq!(opening, Some(90.));
        let committed = draft
            .commit_recorded_pass(finished.origin.stamp, bundle, opening)
            .unwrap();
        let reopened = ProjectDocument::open(&destination).unwrap();
        assert!(reopened.manifest()["tracks"][0]["midiClips"].is_null());
        let map = TempoMap::from_manifest(reopened.manifest()).unwrap();
        assert_eq!(map.bpm_at(0.), 90.);
        assert_eq!(map.bpm_at(1.), 100.);
        assert_eq!(map.beat_to_frame(1., 48_000), 32_000);
        let undone = draft.undo(committed).unwrap();
        let restored = TempoMap::from_manifest(draft.document().manifest()).unwrap();
        assert!(!restored.has_tempo_lane());
        assert_eq!(restored.bpm_at(1.), 90.);
        draft.redo(undone).unwrap();
        assert_eq!(draft.document().manifest(), reopened.manifest());
    }

    #[test]
    fn desktop_session_snapshot_recovers_held_expression_and_warped_impulse() {
        use ndms_engine::Renderer;
        use ndms_media::Audio;
        use ndms_project::ProjectDocument;
        use ndms_realtime::connect;

        let scratch = tempfile::tempdir().unwrap();
        let asset = scratch.path().join("impulse.wav");
        let mut samples = vec![[0.0; 2]; 4_800];
        samples[1_200] = [0.8; 2];
        Audio {
            sample_rate: 48_000,
            frames: samples,
        }
        .write_wav(&asset)
        .unwrap();
        let base = ProjectDocument::new()
            .with_asset_roots(&[scratch.path().to_owned()])
            .unwrap();
        let document = base.with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120},
            "sceneCount":1,
            "session":{"launchQuant":0},
            "tracks":[
                {"type":1, "mute":true, "instrument":{"kind":0},
                 "sessionSlots":[{"scene":0,"lengthBeats":1,"velocityAmount":1,"notes":[
                     {"pitch":60,"start":0,"length":0.3,"velocity":0.8,"mpe":{"bend":[0,0,0.2,2]}}
                 ]}]},
                {"type":0,"sessionSlots":[{"scene":0,"lengthBeats":0.4,"velocityAmount":1,
                 "audio":{"sample":"impulse.wav","gain":1,"sourceOffsetFrames":0,"lengthFrames":4800,
                 "warpEnabled":1,"warpMode":5,"warpBeats":0.4,
                 "warpMarkers":[{"src":0,"beat":0},{"src":4800,"beat":0.4}]}}]}
            ]
        })).unwrap();
        let mut draft = ProjectSession::new(document);
        let origin = Origin::from_session(&draft);
        let stamp = GraphStamp {
            generation: origin.stamp.generation,
            revision: origin.stamp.revision,
        };
        let (mut control, mut audio) =
            connect(Renderer::prepare(draft.document(), 48_000).unwrap(), stamp);
        control.play();
        control.queue_slot_with_velocity(stamp, 0, 0, 0.5).unwrap();
        control.queue_slot_with_velocity(stamp, 1, 0, 0.5).unwrap();
        audio.process(&mut [[0.0; 2]; 1_200]);
        while control.poll_session_event().is_some() {}
        let start = control.snapshot().position;
        assert_eq!(start, 1_200);
        let mut capture = Capture::start_session(
            &scratch.path().join("recordings"),
            origin,
            48_000,
            start,
            control.session_event_loss(),
        )
        .unwrap();
        capture.expect_session_snapshot(control.start_session_pass(stamp).unwrap());
        let mut heard = vec![[0.0; 2]; 6_000];
        audio.process(&mut heard);
        while let Some(event) = control.poll_session_event() {
            capture.session_event(event);
        }
        capture.session_position(
            Some((48_000, control.snapshot().position)),
            Some(control.session_event_loss()),
        );
        capture.request_stop();
        assert!(capture.tick());
        let finished = capture.stop_streams().finish();
        assert!(finished.report.problem.is_none());
        let journal = finished.recording.unwrap();
        let reopened = ndms_recording::recover(journal.directory()).unwrap();
        let destination = scratch.path().join("session.nota");
        let saved = reopened
            .commit(&draft, draft.stamp(), &destination)
            .unwrap();
        draft.commit_recorded_bundle(draft.stamp(), saved).unwrap();

        let saved = ProjectDocument::open(&destination).unwrap();
        let note = &saved.manifest()["tracks"][0]["midiClips"][0]["notes"][0];
        let clip = &saved.manifest()["tracks"][1]["audioClips"][0];
        let near = |value: &Value, reference: f64| {
            let value = value.as_f64().unwrap();
            assert!((value - reference).abs() < 1e-6, "{value} != {reference}");
        };
        near(&note["start"], 0.0);
        near(&note["length"], 0.25);
        near(&note["velocity"], 0.4);
        near(&note["mpe"]["bend"][1], 0.5);
        near(&clip["startBeat"], 0.05);
        near(&clip["warpPlayStart"], 0.05);
        near(&clip["warpPlayEnd"], 0.30);
        near(&clip["gain"], 0.5);
        let mut arrangement = Renderer::prepare(&saved, 48_000).unwrap();
        arrangement.seek(start);
        let mut landed = vec![[0.0; 2]; heard.len()];
        arrangement.process_offline(&mut landed).unwrap();
        let measure = |pcm: &[[f32; 2]]| {
            let frame = pcm
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a[0].abs().total_cmp(&b[0].abs()))
                .unwrap()
                .0;
            let power = pcm
                .iter()
                .map(|sample| f64::from(sample[0]).powi(2))
                .sum::<f64>();
            (frame, (power / pcm.len() as f64).sqrt())
        };
        let (start_frame, heard_rms) = measure(&heard);
        let (saved_frame, landed_rms) = measure(&landed);
        assert_eq!((start_frame, saved_frame), (1_200, 1_200));
        assert!(heard_rms > 0.0 && (heard_rms - landed_rms).abs() < 1e-6);
    }
}

#[cfg(test)]
mod midi_routing_tests {
    use super::*;
    use ndms_session::MidiInputRouting;

    #[cfg(target_os = "macos")]
    #[test]
    fn saved_core_midi_routes_keep_signed_endpoint_ids_and_channels() {
        let selected = midi_source_uid(-47);
        let legacy = MidiInputRouting::from_track(
            &serde_json::json!({"midiInputUid":"-47","midiInputChannel":5}),
        );
        let routed = MidiInputRouting::from_track(
            &serde_json::json!({"midiInputs":[{"uid":"-47","channels":0x8010}]}),
        );
        assert_eq!(capture_midi_channels(&legacy, Some(&selected), 0), 0x10);
        assert_eq!(capture_midi_channels(&routed, Some(&selected), 16), 0x8000);
        assert_eq!(capture_midi_channels(&legacy, Some("47"), 5), 0);
    }

    #[test]
    fn selected_input_masks_preserve_channel_restrictions() {
        let selected = midi_source_uid(47);
        let other = midi_source_uid(48);
        let track = MidiInputRouting::from_track(
            &serde_json::json!({"midiInputs":[{"uid":selected,"channels":0x8010}]}),
        );
        assert_eq!(capture_midi_channels(&track, Some(&selected), 0), 0x8010);
        assert_eq!(capture_midi_channels(&track, Some(&selected), 5), 0x0010);
        assert_eq!(capture_midi_channels(&track, Some(&selected), 7), 0);
        assert_eq!(capture_midi_channels(&track, Some(&other), 0), 0);
        assert_eq!(
            capture_midi_channels(&MidiInputRouting::All(u16::MAX), Some(&selected), 5),
            0x0010
        );
        let legacy = MidiInputRouting::from_track(
            &serde_json::json!({"midiInputUid":selected,"midiInputChannel":16}),
        );
        assert_eq!(capture_midi_channels(&legacy, Some(&selected), 0), 0x8000);
    }

    #[test]
    fn f2269_recording_plans_only_owner_selected_ports_with_their_channel_masks() {
        let settings = Settings {
            midi_ports: vec![-35, 71, 99],
            ..Default::default()
        };
        let track = MidiInputRouting::from_track(&serde_json::json!({"midiInputs":[
            {"uid":midi_source_uid(71),"channels":0x4008},
            {"uid":midi_source_uid(-35),"channels":0x8010},
            {"uid":midi_source_uid(111),"channels":0xffff}
        ]}));
        for slot in [false, true] {
            assert_eq!(
                physical_midi_routes(&track, &settings, slot),
                [(-35, 0x8010), (71, 0x4008)]
            );
            assert_eq!(
                physical_midi_routes(&MidiInputRouting::All(1), &settings, slot),
                [(-35, 1), (71, 1), (99, 1)]
            );
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod gamepad_tests;

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod keyboard_tests;

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod monitor_tests;
