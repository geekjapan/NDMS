// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod midi;

use std::path::Path;
use std::time::{Duration, Instant};

use ndms_io::{
    ChannelPair, Input, InputChannels, InputDevice, InputMonitor, InputRoute, InputStatus,
    OutputMonitor,
};
use ndms_realtime::{GraphStamp, SessionEvent, SessionEventKind};
use ndms_recording::{
    AudioRoute, CaptureStats, MidiMode, MidiRoute, Recorder, RecordingConfig, Source,
};
use ndms_session::ProjectSession;
use ndms_transport::TempoMap;
use serde_json::Value;

use super::{Finished, Origin};

pub(super) struct Settings {
    pub(super) audio_device: Option<String>,
    pub(super) midi_device: Option<i32>,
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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            audio_device: None,
            midi_device: None,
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
        }
    }
}

pub(super) fn has_armed_hardware(session: &ProjectSession) -> bool {
    session.document().manifest()["tracks"]
        .as_array()
        .is_some_and(|tracks| {
            tracks.iter().any(|track| {
                track["armed"].as_bool() == Some(true)
                    && track["type"].as_i64().unwrap_or_default() == 0
                    && track["recordInput"].as_i64().unwrap_or_default() == 0
            })
        })
}

pub(super) fn hardware_channels(track: &Value) -> Result<(u16, u8), &'static str> {
    if track["recordInput"].as_i64().unwrap_or_default() != 0 {
        return Err("Internal bus recording is unavailable.");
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

struct Range {
    start: u64,
    punch_in: Option<u64>,
    punch_out: Option<u64>,
    loop_frames: Option<u64>,
}

fn range(
    tempo: &TempoMap,
    rate: u32,
    beat: f64,
    settings: &Settings,
) -> Result<Range, &'static str> {
    let start = tempo.beat_to_frame(beat, rate);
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
    })
}

fn open(
    root: &Path,
    config: RecordingConfig,
) -> Result<(ndms_recording::CaptureStream, Recorder), String> {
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
    })?;
    ndms_recording::open(root, config).map_err(|error| error.to_string())
}

#[derive(Default)]
pub(super) struct CaptureReport {
    pub(super) device_lost: u64,
    pub(super) problem: Option<String>,
    pub(super) monitor_note: Option<String>,
    pub(super) monitor_dropped: u64,
}

pub(super) struct Capture {
    origin: Origin,
    recorder: Recorder,
    input: Option<Input>,
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    midi: Option<midi::Source>,
    rate: u32,
    span: Range,
    delay: u64,
    now: u64,
    stop: Option<(u64, Instant)>,
    report: CaptureReport,
    session: Option<Session>,
    monitoring: bool,
}

struct Session {
    sink: ndms_recording::SessionInput,
    stamp: GraphStamp,
    initial_loss: u64,
    last_sequence: Option<u64>,
}

impl Capture {
    pub(super) fn start(
        root: &Path,
        origin: Origin,
        session: &ProjectSession,
        beat: f64,
        settings: &Settings,
        monitor_rate: Option<u32>,
    ) -> Result<(Self, Option<OutputMonitor>), String> {
        let tracks = session.document().manifest()["tracks"]
            .as_array()
            .ok_or("The project does not contain a track list.")?;
        let mut selected_audio = Vec::new();
        let mut midi_routes = Vec::new();
        for (index, track) in tracks.iter().enumerate() {
            if track["armed"].as_bool() != Some(true) {
                continue;
            }
            match track["type"].as_i64().unwrap_or_default() {
                0 => selected_audio.push((index, hardware_channels(track)?)),
                1 => midi_routes.push(MidiRoute {
                    track: index,
                    mode: if settings.midi_replace {
                        MidiMode::Replace
                    } else {
                        MidiMode::Overdub
                    },
                }),
                _ => return Err("Only audio and MIDI tracks can be recorded.".into()),
            }
        }
        if selected_audio.is_empty() && midi_routes.is_empty() {
            return Err("Arm at least one audio or MIDI track.".into());
        }
        let device = if selected_audio.is_empty() {
            None
        } else {
            let id = settings
                .audio_device
                .as_deref()
                .ok_or("Select an audio input device.")?;
            Some(InputDevice::select(id).map_err(|error| error.to_string())?)
        };
        let channels = device.as_ref().map_or(0, |device| device.config().channels);
        let rate = device
            .as_ref()
            .map_or(48_000, |device| device.config().sample_rate);
        let mappings = selected_audio
            .iter()
            .map(|&(_, (first, width))| input_channels(first, width, channels))
            .collect::<Result<Vec<_>, _>>()?;
        let monitors: Vec<_> = selected_audio
            .iter()
            .zip(&mappings)
            .filter_map(|((index, _), channels)| {
                (tracks[*index]["monitor"].as_bool() == Some(true)).then_some(*channels)
            })
            .collect();
        let (input_monitor, output_monitor, monitor_note) = match monitors.as_slice() {
            [channels] if monitor_rate == Some(rate) => {
                let (input, output) =
                    ndms_recording::monitor_pair(4_096).map_err(|error| error.to_string())?;
                (
                    Some(InputMonitor {
                        channels: *channels,
                        sink: input,
                    }),
                    Some(OutputMonitor {
                        generation: origin.stamp.generation,
                        gain: 0.25,
                        sink: output,
                    }),
                    None,
                )
            }
            [] => (None, None, None),
            [_] => (
                None,
                None,
                Some("Monitoring needs a connected output at the input sample rate.".into()),
            ),
            _ => (
                None,
                None,
                Some("Select a single armed track for input monitoring.".into()),
            ),
        };
        let tempo = TempoMap::from_manifest(session.document().manifest())
            .map_err(|error| error.to_string())?;
        let span = range(&tempo, rate, beat, settings)?;
        let delay = if device.is_some() {
            u64::from(settings.delay_in) + u64::from(settings.delay_out)
        } else {
            0
        };
        let generation = origin.stamp.generation;
        let audio = selected_audio
            .into_iter()
            .map(|(track, (_, width))| AudioRoute {
                track,
                channels: u16::from(width),
                source: Source::Physical {
                    input_frames: settings.delay_in,
                    output_frames: settings.delay_out,
                },
            })
            .collect::<Vec<_>>();
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        if !midi_routes.is_empty() {
            return Err("Native MIDI recording is unavailable on this platform.".into());
        }
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let midi_plan = if midi_routes.is_empty() {
            None
        } else {
            Some((
                settings.midi_device.ok_or("Select a MIDI source.")?,
                settings.midi_channel,
                midi_routes.iter().map(|route| route.track).collect(),
            ))
        };
        let config = RecordingConfig {
            generation,
            sample_rate: rate,
            start_frame: span.start,
            punch_in: span.punch_in,
            punch_out: span.punch_out,
            loop_frames: span.loop_frames,
            audio_queue_frames: 16_384,
            event_queue_capacity: 8_192,
            audio,
            midi: midi_routes,
            session_slots: false,
        };
        let (stream, recorder) = open(root, config)?;
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let midi = midi_plan
            .map(|(id, channel, tracks)| {
                midi::Source::open(id, channel, tracks, stream.midi, span.start)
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
        let input = device
            .map(|device| device.start(generation, span.start, routes, input_monitor))
            .transpose()
            .map_err(|error| {
                format!(
                    "{error}. Recovery journal: {}",
                    recorder.directory().display()
                )
            })?;
        Ok((
            Self {
                origin,
                recorder,
                input,
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                midi,
                rate,
                now: span.start,
                span,
                delay,
                stop: None,
                report: CaptureReport {
                    monitor_note,
                    ..CaptureReport::default()
                },
                session: None,
                monitoring: false,
            },
            output_monitor,
        ))
    }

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
                audio_queue_frames: 0,
                event_queue_capacity: 8_192,
                audio: Vec::new(),
                midi: Vec::new(),
                session_slots: true,
            },
        )?;
        Ok(Self {
            origin,
            recorder,
            input: None,
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            midi: None,
            rate,
            span,
            delay: 0,
            now: frame,
            stop: None,
            report: CaptureReport::default(),
            session: Some(Session {
                sink: stream.session,
                stamp,
                initial_loss,
                last_sequence: None,
            }),
            monitoring: false,
        })
    }

    pub(super) fn is_session(&self) -> bool {
        self.session.is_some()
    }

    pub(super) fn session_position(&mut self, clock: Option<(u32, u64)>, loss: Option<u64>) {
        let Some(session) = &self.session else { return };
        if loss.is_some_and(|loss| loss != session.initial_loss) {
            self.report.problem = Some(
                "Session transitions were lost. The captured arrangement is incomplete.".into(),
            );
        }
        match clock {
            Some((rate, frame)) if rate == self.rate && frame >= self.now => self.now = frame,
            _ => {
                self.report.problem.get_or_insert_with(|| {
                    "Session playback stopped or its recording clock changed.".into()
                });
            }
        }
    }

    pub(super) fn session_event(&mut self, event: SessionEvent) {
        let Some(session) = &mut self.session else {
            return;
        };
        if event.stamp != session.stamp {
            return;
        }
        if session
            .last_sequence
            .replace(event.sequence)
            .is_some_and(|last| last.checked_add(1) != Some(event.sequence))
        {
            self.report.problem = Some(
                "Session transitions were lost. The captured arrangement is incomplete.".into(),
            );
        }
        match event.kind {
            SessionEventKind::Transition(change) => {
                if change.frame >= self.span.start
                    && self.stop.is_none_or(|(frame, _)| change.frame < frame)
                    && !session.sink.change(
                        session.stamp.generation,
                        change.frame,
                        change.track,
                        change.started.then_some(change.scene),
                    )
                {
                    self.report.problem = Some("Session transition queue overflowed.".into());
                }
            }
            SessionEventKind::GraphReplaced { frame, .. } | SessionEventKind::Closed { frame } => {
                self.now = self.now.max(frame);
                self.stop_at(frame.max(self.span.start));
            }
            SessionEventKind::RenderFault { frame } => {
                self.report.problem = Some("Session playback stopped after a render fault.".into());
                self.now = self.now.max(frame);
                self.stop_at(frame.max(self.span.start));
            }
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

    pub(super) fn report(&self) -> &CaptureReport {
        &self.report
    }

    pub(super) fn directory(&self) -> &Path {
        self.recorder.directory()
    }

    pub(super) fn stats(&self) -> CaptureStats {
        self.recorder.stats()
    }

    pub(super) fn elapsed(&self) -> f64 {
        self.now.saturating_sub(self.span.start) as f64 / f64::from(self.rate)
    }

    pub(super) fn stopping(&self) -> bool {
        self.stop.is_some()
    }

    pub(super) fn awaiting_punch(&self) -> bool {
        self.span.punch_in.is_some_and(|frame| self.now < frame)
    }

    pub(super) fn request_stop(&mut self) {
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
        let frame = self
            .span
            .punch_out
            .map_or(frame, |punch_out| frame.min(punch_out));
        self.stop_at(frame);
    }

    fn stop_at(&mut self, frame: u64) {
        self.stop.get_or_insert_with(|| {
            let tail = Duration::from_secs_f64(self.delay as f64 / f64::from(self.rate));
            (frame, Instant::now() + tail + Duration::from_millis(500))
        });
    }

    pub(super) fn tick(&mut self) -> bool {
        let status = self.input.as_ref().map(Input::status);
        if let Some(status) = status {
            self.observe_input(status);
        }

        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if let Some(midi) = &mut self.midi {
            if status.is_none() {
                match midi.now(self.rate) {
                    Ok(frame) => self.now = frame,
                    Err(error) => {
                        self.report.problem.get_or_insert_with(|| error.to_string());
                    }
                }
            }
            if let Err(error) = midi.poll(
                status,
                self.rate,
                self.origin.stamp.generation,
                self.stop.map(|(frame, _)| frame),
            ) {
                self.report.problem.get_or_insert(error);
            }
        }

        if self.recorder.writer_failed() {
            self.report.problem = Some("Recording journal could not be written.".into());
        }
        if self.report.problem.is_some() {
            self.request_stop();
            return true;
        }
        if let Some(end) = self.span.punch_out
            && self.now >= end
        {
            self.stop_at(end);
        }
        let Some((end, timeout)) = self.stop else {
            return false;
        };
        let target = if end <= self.span.punch_in.unwrap_or(self.span.start) {
            end
        } else {
            end.saturating_add(self.delay)
        };
        if self.now >= target && self.recorder.audio_frames_ready(end) {
            true
        } else if Instant::now() >= timeout {
            self.report.problem = Some(
                "The calibrated input tail ended early. Missing audio is reported in the take."
                    .into(),
            );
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
        let end = self.stop.map_or(self.now, |(end, _)| end.min(self.now));
        Finalize {
            origin: self.origin,
            recorder: self.recorder,
            end,
            report: self.report,
        }
    }
}

pub(super) struct Finalize {
    origin: Origin,
    recorder: Recorder,
    end: u64,
    report: CaptureReport,
}

impl Finalize {
    pub(super) fn finish(self) -> Finished {
        Finished {
            origin: self.origin,
            recording: self.recorder.finish(self.end),
            report: self.report,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        let frames = range(&tempo, 48_000, 8.0, &settings).unwrap();
        assert_eq!(frames.start, 192_000);
        assert_eq!(frames.punch_in, Some(216_000));
        assert_eq!(frames.punch_out, Some(408_000));
        assert_eq!(frames.loop_frames, Some(96_000));
        settings.punch_out = 1.0;
        assert!(range(&tempo, 48_000, 8.0, &settings).is_err());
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
        let origin = Origin {
            stamp: draft.stamp(),
            document: draft.document().clone(),
        };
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
}
