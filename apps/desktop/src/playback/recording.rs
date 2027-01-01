// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use ndms_project::ProjectDocument;
use serde_json::Value;

use super::Playback;

/// How much of an internal bus waits for a window that hangs. Nota ea4778c2 queues 2^17 frames,
/// 2.7 s at 48 kHz (model/EngineTypes.h 102). Later frames are lost and read as silence.
const BUS_QUEUE_FRAMES: usize = 1 << 17;

#[derive(Clone)]
pub(crate) struct SlotCountIn {
    meter: ndms_transport::MeterMarker,
    pulse_frames: f64,
    beat_frames: f64,
    pub(crate) frames: u64,
    pub(crate) clock: ndms_realtime::CountInClock,
}

#[derive(Clone)]
pub(crate) struct ArrangementCountIn {
    pub(crate) rate: u32,
    pub(crate) clock: ndms_io::RecordingClock,
    pub(crate) frames: i64,
    stamp: ndms_realtime::GraphStamp,
    frame: u64,
    beat: f64,
    count: SlotCountIn,
}

#[derive(Clone)]
pub(crate) struct ArrangementRolling {
    pub(crate) rate: u32,
    retake_frame: Option<u64>,
    /// When the transport started, unless this take starts it over.
    pub(crate) playing_since: Option<u64>,
    pub(crate) clock: ndms_io::RecordingClock,
    stamp: ndms_realtime::GraphStamp,
}

impl ArrangementRolling {
    /// Whether the song returns to where the last take began.
    pub(crate) fn is_retake(&self) -> bool {
        self.retake_frame.is_some()
    }
}
impl ArrangementCountIn {
    pub(crate) fn count_in(&self) -> &ndms_realtime::CountInClock {
        &self.count.clock
    }
}

impl SlotCountIn {
    pub(crate) fn new(
        session: &ndms_session::ProjectSession,
        beat: f64,
        bpm: f64,
        rate: u32,
        bars: u8,
    ) -> Result<Self, String> {
        let map = ndms_transport::MeterMap::from_manifest(session.document().manifest())
            .map_err(|error| error.to_string())?;
        let meter = map.at_beat(beat).marker;
        let bar_frames = meter.beats_per_bar() * f64::from(rate) * 60.0 / bpm;
        let frames = (bar_frames * f64::from(bars)).round() as u64;
        Ok(Self {
            meter,
            pulse_frames: bar_frames / f64::from(meter.pulses_per_bar()),
            beat_frames: bar_frames / f64::from(meter.numerator),
            frames,
            clock: ndms_realtime::CountInClock::new(frames),
        })
    }

    /// Negative bars that count up to the start, such as −2.1 to −1.4 in 4/4
    /// (Nota TransportViewModel.cs 396-405 at ea4778c2).
    fn readout(&self, remaining: u64) -> String {
        let per_bar = self.meter.numerator;
        // The beat that is sounding counts as left.
        let beats = remaining as f64 * self.clock.current().speed / self.beat_frames;
        let left = (beats - 1e-6).ceil().max(1.0) as u32;
        let (bar, beat) = (left.div_ceil(per_bar), per_bar - (left - 1) % per_bar);
        format!("\u{2212}{bar}.{beat}")
    }

    fn mixer(
        self,
        rate: u32,
        sounds: ndms_engine::ClickSounds,
    ) -> Box<ndms_realtime::CountInMixer> {
        let mut frame = 0_u64;
        let mut last = None;
        let mut voice = ndms_engine::ClickVoice::default();
        Box::new(move |main, _| {
            // The callback changes the tempo between blocks.
            let tempo = self.clock.current();
            let passed = self.frames as f64 - tempo.left;
            for sample in main {
                let played = passed + (frame - tempo.from) as f64 * tempo.speed;
                let pulse = (played / self.pulse_frames + 1e-9) as u64;
                if last != Some(pulse) {
                    voice.trigger(self.meter.click_accent(pulse), rate, &sounds);
                    last = Some(pulse);
                }
                *sample = voice.frame(rate, 1.0, &sounds);
                frame += 1;
            }
        })
    }
}

impl Playback {
    /// The position readout while a count-in runs.
    pub(crate) fn count_in_readout(&self) -> Option<String> {
        let remaining = self.output.as_ref()?.count_in_remaining();
        (remaining != 0).then(|| Some(self.count_in.as_ref()?.readout(remaining)))?
    }

    pub(crate) fn recording_preview_control(&mut self) -> Option<&mut ndms_realtime::Control> {
        Some(self.output.as_mut()?.control())
    }

    pub(crate) fn live_recording_document(
        session: &ndms_session::ProjectSession,
    ) -> Result<Cow<'_, ProjectDocument>, String> {
        let document = session
            .playback_document()
            .map_err(|error| error.to_string())?;
        let capture_monitor = |track: &Value| {
            let source = &track["recordInput"];
            track["monitor"] == true
                && track["type"].as_i64().unwrap_or_default() == 0
                && (source.is_null() || matches!(source.as_i64(), Some(0 | -1)))
        };
        let Some(tracks) = document.manifest()["tracks"].as_array() else {
            return Ok(document);
        };
        if !tracks.iter().any(capture_monitor) {
            return Ok(document);
        }
        // Physical sources require an authorized input. Master is silenced in the live graph.
        let mut manifest = document.manifest().clone();
        if let Some(tracks) = manifest["tracks"].as_array_mut() {
            for track in tracks.iter_mut().filter(|track| capture_monitor(track)) {
                track["monitor"] = Value::Bool(false);
            }
        }
        document
            .with_manifest(manifest)
            .map(Cow::Owned)
            .map_err(|error| error.to_string())
    }

    pub(super) fn master_monitor_inputs(session: &ndms_session::ProjectSession) -> Vec<usize> {
        session.document().manifest()["tracks"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, track)| {
                track["monitor"] == true
                    && track["type"].as_i64().unwrap_or_default() == 0
                    && track["recordInput"].as_i64() == Some(-1)
            })
            .map(|(index, _)| index)
            .collect()
    }

    pub(crate) fn monitor_ready(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(ndms_io::Output::monitor_ready)
    }

    pub(crate) fn monitor_destination(&self, synthetic: bool) -> Option<(u64, u32)> {
        let output = self.output.as_ref()?;
        if output.status().needs_reconnect
            || (output.config().is_silent() && !(cfg!(test) && synthetic))
        {
            return None;
        }
        Some((output.monitor_connection(), output.sample_rate()))
    }

    pub(crate) fn hardware_monitor_routes(
        session: &ndms_session::ProjectSession,
    ) -> Vec<(ndms_engine::HardwareMonitorRoute, usize)> {
        Self::hardware_input_routes(session, |track| track["monitor"] == true)
    }

    pub(crate) fn armed_input_meters(
        session: &ndms_session::ProjectSession,
    ) -> Vec<(ndms_engine::HardwareMonitorRoute, usize)> {
        Self::hardware_input_routes(session, |track| {
            track["armed"] == true && track["monitor"] != true && track["frozenState"].is_null()
        })
    }

    pub(crate) fn show_armed_input_level(
        &mut self,
        stamp: ndms_session::Stamp,
        index: usize,
        level: Option<ndms_engine::MixerLevel>,
    ) {
        if self.mixer_reader.as_ref().is_some_and(|(graph, _)| {
            graph.generation == stamp.generation && graph.revision == stamp.revision
        }) && let Some(track) = self.mixer_levels.get_mut(index)
        {
            *track = level;
        }
    }

    fn hardware_input_routes(
        session: &ndms_session::ProjectSession,
        selected: impl Fn(&Value) -> bool,
    ) -> Vec<(ndms_engine::HardwareMonitorRoute, usize)> {
        session.document().manifest()["tracks"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, track)| {
                selected(track)
                    && track["type"].as_i64().unwrap_or_default() == 0
                    && (track["recordInput"].is_null() || track["recordInput"].as_i64() == Some(0))
            })
            .filter_map(|(index, track)| {
                let id = session.track_id(index)?;
                let (first_channel, width) = crate::record::hardware_channels(track).ok()?;
                Some((
                    ndms_engine::HardwareMonitorRoute {
                        track_id: id.into(),
                        first_channel,
                        width,
                    },
                    index,
                ))
            })
            .collect()
    }

    pub(crate) fn prepare_arrangement_bus(
        &mut self,
        session: &ndms_session::ProjectSession,
        node: ndms_engine::NodeId,
    ) -> Result<(u32, ndms_realtime::BusCapture), String> {
        let stamp = super::stamp(session);
        if self.preparing || self.graph_target != Some(stamp) {
            return Err(
                "Connect the audio output and wait for the current project to load.".into(),
            );
        }
        let output = self
            .output
            .as_mut()
            .filter(|output| !output.status().needs_reconnect)
            .ok_or("Connect the audio output before recording an internal bus.")?;
        let control = output.control();
        let current = control.snapshot();
        if current.stamp != stamp || current.closed || current.faulted || current.render_faulted {
            return Err("The current project is not ready on the audio output.".into());
        }
        if current.playing {
            return Err("Wait for playback to stop before recording an internal bus.".into());
        }
        let capture = control
            .start_bus_capture(stamp, node, BUS_QUEUE_FRAMES)
            .map_err(|error| error.to_string())?;
        Ok((output.sample_rate(), capture))
    }

    /// Bind an internal bus tap for a Session slot take, either from stop or while playing
    /// (Nota ea4778c2 recording/EngineRecording.cpp 467).
    pub(crate) fn prepare_slot_bus(
        &mut self,
        session: &ndms_session::ProjectSession,
        node: ndms_engine::NodeId,
        rolling: Option<ndms_io::RecordingClock>,
    ) -> Result<(u32, ndms_realtime::BusCapture), String> {
        let stamp = super::stamp(session);
        if self.preparing || self.graph_target != Some(stamp) {
            return Err(
                "Connect the audio output and wait for the current project to load.".into(),
            );
        }
        let output = self
            .output
            .as_mut()
            .filter(|output| !output.status().needs_reconnect)
            .ok_or("Connect the audio output before recording an internal bus.")?;
        let rate = output.sample_rate();
        let current = output.control().snapshot();
        if current.stamp != stamp || current.closed || current.faulted || current.render_faulted {
            return Err("The current project is not ready on the audio output.".into());
        }
        let capture = if let Some(clock) = rolling {
            output
                .arm_rolling_take(stamp, Some((node, BUS_QUEUE_FRAMES)), clock, None, false)
                .map_err(|error| error.to_string())?
                .bus
                .expect("requested a slot bus")
        } else {
            if current.playing {
                return Err("Wait for playback to stop before recording an internal bus.".into());
            }
            output
                .control()
                .start_bus_capture(stamp, node, BUS_QUEUE_FRAMES)
                .map_err(|error| error.to_string())?
        };
        Ok((rate, capture))
    }

    pub(crate) fn plan_arrangement_rolling(
        &mut self,
        session: &ndms_session::ProjectSession,
        retake_beat: Option<f64>,
    ) -> Result<ArrangementRolling, String> {
        let stamp = super::stamp(session);
        // Play may not have reached a callback yet. The armed take waits for that callback.
        let rolling = self.playing && !self.slot_count_pending();
        let snapshot = self
            .arrangement_count_in_snapshot(stamp)
            .filter(|_| rolling)
            .ok_or("Wait for the current Arrangement playback before recording.")?;
        let rate = snapshot
            .device_rate()
            .ok_or("Recording requires an integral device sample rate.")?;
        let retake_frame = retake_beat
            .map(|beat| {
                session
                    .playback_tempo()
                    .map(|tempo| tempo.beat_to_frame(beat, rate))
            })
            .transpose()
            .map_err(|error| error.to_string())?;
        Ok(ArrangementRolling {
            rate,
            stamp,
            playing_since: self.rolling_since.filter(|_| retake_frame.is_none()),
            retake_frame,
            clock: ndms_io::RecordingClock::default(),
        })
    }

    pub(crate) fn arm_arrangement_rolling(
        &mut self,
        plan: &ArrangementRolling,
        bus: Option<ndms_engine::NodeId>,
        follow_session: bool,
    ) -> Result<ndms_realtime::RollingCapture, String> {
        let tap = self
            .output
            .as_mut()
            .ok_or("The playback recording clock is unavailable.")?
            .arm_rolling_take(
                plan.stamp,
                bus.map(|node| (node, BUS_QUEUE_FRAMES)),
                plan.clock.clone(),
                plan.retake_frame,
                follow_session,
            )
            .map_err(|error| error.to_string())?;
        self.transport_changed();
        self.arrangement_bus_recording = true;
        Ok(tap)
    }

    /// Whether the callback reports playback, or `None` once this take's transport is gone.
    /// `take` is the newest project revision that the take belongs to. A take that has `followed`
    /// an edit plays on through the older graphs until that revision is ready.
    pub(crate) fn arrangement_rolling_playing(
        &mut self,
        plan: &ArrangementRolling,
        take: ndms_session::Stamp,
        followed: bool,
    ) -> Option<bool> {
        let snapshot = self.arrangement_take_snapshot(plan.stamp, take, followed)?;
        self.playing.then_some(snapshot.playing)
    }

    /// The callback state while it plays a graph of the take that started on `first`.
    fn arrangement_take_snapshot(
        &mut self,
        first: ndms_realtime::GraphStamp,
        ndms_session::Stamp {
            generation,
            revision,
        }: ndms_session::Stamp,
        followed: bool,
    ) -> Option<ndms_realtime::Snapshot> {
        let take = ndms_realtime::GraphStamp {
            generation,
            revision,
        };
        if followed {
            self.take_clock(first.revision, take)
        } else {
            self.arrangement_count_in_snapshot(take)
        }
    }

    /// Carry the running take through every graph published from now on, starting from the graph
    /// of this project.
    pub(crate) fn follow_take(
        &mut self,
        session: &ndms_session::ProjectSession,
        bus: Option<ndms_engine::NodeId>,
    ) {
        self.carrying_take = true;
        self.take_source = match bus {
            Some(ndms_engine::NodeId::Track(track)) => session.track_id(track),
            _ => None,
        };
    }

    /// Let the next publication end the running take.
    pub(crate) fn leave_take(&mut self) {
        self.carrying_take = false;
    }

    /// Whether hosted plug-ins sound in the playing graph. An edit starts them again.
    pub(crate) fn plays_hosted_plugins(&self) -> bool {
        !self.hosted_workers.is_empty()
    }

    pub(crate) fn finish_arrangement_rolling(&mut self) {
        self.arrangement_bus_recording = false;
    }

    pub(crate) fn plan_arrangement_count_in(
        &mut self,
        session: &ndms_session::ProjectSession,
        beat: f64,
        bars: u8,
    ) -> Result<ArrangementCountIn, String> {
        let stamp = super::stamp(session);
        let snapshot = self
            .arrangement_count_in_snapshot(stamp)
            .filter(|snapshot| !snapshot.playing && !self.playing)
            .ok_or("Connect the audio output and wait for the Arrangement transport to stop.")?;
        let rate = snapshot
            .device_rate()
            .ok_or("Recording requires an integral device sample rate.")?;
        let tempo = session
            .playback_tempo()
            .map_err(|error| error.to_string())?;
        let count = SlotCountIn::new(session, beat, tempo.clock_bpm(beat), rate, bars)?;
        let frames = i64::try_from(count.frames).map_err(|_| "The count-in is too long.")?;
        Ok(ArrangementCountIn {
            rate,
            clock: ndms_io::RecordingClock::default(),
            frames,
            stamp,
            frame: tempo.beat_to_frame(beat, rate),
            beat,
            count,
        })
    }

    #[cfg(test)]
    pub(crate) fn connect_recording_test_clock(&mut self, session: &ndms_session::ProjectSession) {
        let stamp = super::stamp(session);
        let negotiation = ndms_io::Output::negotiate_silent();
        let renderer = self.test_clock_renderer(session, negotiation.config().sample_rate);
        self.output = Some(negotiation.open_prepared(renderer, stamp).unwrap());
        self.graph_target = Some(stamp);
    }

    #[cfg(test)]
    fn test_clock_renderer(
        &mut self,
        session: &ndms_session::ProjectSession,
        rate: u32,
    ) -> ndms_engine::Renderer {
        let doc = Self::live_recording_document(session).unwrap();
        let custom = self.custom_permissions.plan(session).unwrap();
        let doc = custom.prepare_document(&doc).unwrap();
        let mut renderer =
            ndms_engine::Renderer::prepare_with_custom(&doc, rate, custom.programs()).unwrap();
        renderer.silence_master_monitor_inputs(Self::master_monitor_inputs(session));
        renderer.set_hardware_monitor_routes(Self::hardware_monitor_routes(session));
        let stamp = super::stamp(session);
        self.mixer_reader = Some((stamp, renderer.observe_mixer_levels().unwrap()));
        self.track_peaks = Some((
            stamp,
            crate::studio::RoutingMeters::observe(&mut renderer, session),
        ));
        self.device_meters = super::DeviceMeters::observe(&mut renderer, stamp).unwrap();
        self.published = Some(super::GraphSource::new(session, doc).into());
        self.unpublished_edit = None;
        renderer
    }

    /// The transport moves only when the caller steps the returned clock.
    #[cfg(test)]
    pub(crate) fn connect_stepped_test_clock(
        &mut self,
        session: &ndms_session::ProjectSession,
    ) -> ndms_io::StepClock {
        self.connect_stepped_test_clock_at(session, 48_000)
    }

    /// The same clock prepared at `rate` Hz.
    #[cfg(test)]
    pub(crate) fn connect_stepped_test_clock_at(
        &mut self,
        session: &ndms_session::ProjectSession,
        rate: u32,
    ) -> ndms_io::StepClock {
        let stamp = super::stamp(session);
        let renderer = self.test_clock_renderer(session, rate);
        let (output, clock) = ndms_io::Output::open_stepped(renderer, stamp);
        self.output = Some(output);
        self.graph_target = Some(stamp);
        clock
    }

    /// Let the keyboard see what the stepped clock has rendered, as a frame of the app does.
    #[cfg(test)]
    pub(crate) fn observe_test_clock(&mut self) {
        self.snapshot = Some(self.output.as_mut().unwrap().control().snapshot());
    }

    #[cfg(test)]
    pub(crate) fn test_pressed_pitches(&mut self, track: usize) -> u128 {
        let stamp = self.graph_target.expect("test graph");
        let control = self.output.as_mut().expect("test output").control();
        control.pressed_pitches(stamp, track)
    }

    /// The same clock as a connected device whose outputs Main and Cue can use.
    #[cfg(test)]
    pub(crate) fn connect_stepped_test_device(
        &mut self,
        session: &ndms_session::ProjectSession,
        id: &str,
        channels: u16,
    ) -> ndms_io::StepClock {
        let stamp = super::stamp(session);
        let renderer = self.test_clock_renderer(session, 48_000);
        let (output, clock) = ndms_io::Output::open_stepped_device(id, channels, renderer, stamp);
        self.output = Some(output);
        self.graph_target = Some(stamp);
        clock
    }
    /// Block until the graph being prepared is ready, and leave it for the next tick.
    #[cfg(test)]
    pub(crate) fn test_clock_position(&mut self) -> u64 {
        self.output.as_mut().unwrap().control().snapshot().position
    }

    /// Block until the graph being prepared is ready, and leave it for the next tick.
    #[cfg(test)]
    pub(crate) fn wait_for_prepared_graph(&mut self) {
        if let Some(job) = &mut self.pending {
            crate::record::stepped::wait_for_result(&mut job.result);
        }
    }

    /// Launch empty slots on the next quantum after everything the callback has played.
    #[cfg(test)]
    pub(crate) fn launch_empty_test_slots(
        &mut self,
        slots: &[(usize, usize)],
    ) -> ndms_realtime::SessionRequestId {
        let control = self.output.as_mut().unwrap().control();
        let stamp = control.snapshot().stamp;
        control
            .queue_recording_boundaries(stamp, slots, true)
            .unwrap()
    }

    /// Start clips at once and show them as the rows that the tracks play.
    #[cfg(test)]
    pub(crate) fn play_test_slots(&mut self, slots: &[(usize, usize)]) {
        let control = self.output.as_mut().unwrap().control();
        let stamp = control.snapshot().stamp;
        for &(track, scene) in slots {
            control.queue_slot_immediate(stamp, track, scene).unwrap();
            self.slots.insert(
                track,
                super::SlotState {
                    active: Some(scene),
                    pending: None,
                    position_millibeats: None,
                    frame: 0,
                    current: true,
                },
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn seek_recording_test_clock(&mut self, beat: f64) {
        self.output.as_mut().unwrap().control().seek_beat(beat);
    }

    #[cfg(test)]
    pub(crate) fn play_recording_test_clock(&mut self) {
        self.output.as_mut().unwrap().control().play();
        self.playing = true;
    }

    #[cfg(test)]
    pub(crate) fn launch_test_scene(&mut self, scene: usize) {
        let control = self.output.as_mut().unwrap().control();
        let stamp = control.snapshot().stamp;
        control.queue_scene(stamp, scene).unwrap();
    }

    #[cfg(test)]
    pub(crate) fn fail_test_graph(&mut self) {
        self.pending = None;
        self.setup_failed("The test graph failed.".into());
    }

    #[cfg(test)]
    pub(crate) fn recording_test_snapshot(&mut self) -> ndms_realtime::Snapshot {
        self.output.as_mut().unwrap().control().snapshot()
    }

    #[cfg(test)]
    pub(crate) fn poll_recording_test_receipts(&mut self) {
        let control = self.output.as_mut().unwrap().control();
        while control.poll_session_receipt().is_some() {}
    }

    fn arrangement_count_in_snapshot(
        &mut self,
        stamp: ndms_realtime::GraphStamp,
    ) -> Option<ndms_realtime::Snapshot> {
        if self.preparing || self.graph_target != Some(stamp) {
            return None;
        }
        self.input_clock()?;
        let snapshot = self.output.as_mut()?.control().snapshot();
        (snapshot.stamp == stamp).then_some(snapshot)
    }

    pub(crate) fn start_arrangement_count_in(
        &mut self,
        plan: ArrangementCountIn,
        follow_session: bool,
    ) -> Result<Option<ndms_realtime::SessionPass>, String> {
        self.arrangement_count_in_snapshot(plan.stamp)
            .filter(|snapshot| {
                !snapshot.playing && !self.playing && snapshot.device_rate() == Some(plan.rate)
            })
            .ok_or("Playback changed before the Arrangement recording started.")?;
        let output = self.output.as_mut().expect("clock has output");
        let mixer = output.clocked_count_in_mixer(
            plan.clock,
            (plan.count.clone()).mixer(plan.rate, self.click_sounds.clone()),
        );
        let pass = output
            .control()
            .arm_arrangement_take(
                plan.stamp,
                plan.frame,
                plan.count.clock.clone(),
                mixer,
                follow_session,
            )
            .map_err(|error| error.to_string())?;
        self.count_in = Some(plan.count);
        self.external_midi.playing(true);
        self.transport_changed();
        self.arrangement_bus_recording = true;
        self.playing = true;
        self.beat = plan.beat;
        self.arrangement_play_anchor = plan.beat;
        self.error = None;
        Ok(pass)
    }

    /// Import the playing beat when the Arrangement count-in completes. Return `None` once
    /// the take's transport is gone. `take` and `followed` are those of `arrangement_rolling_playing`.
    pub(crate) fn poll_arrangement_count_in(
        &mut self,
        plan: &ArrangementCountIn,
        take: ndms_session::Stamp,
        followed: bool,
    ) -> Option<bool> {
        let pending = self.slot_count_pending();
        let snapshot = self.arrangement_take_snapshot(plan.stamp, take, followed)?;
        if pending {
            return Some(false);
        }
        if !snapshot.playing || plan.clock.host_time().is_none() {
            return None;
        }
        if plan.frames > 0 {
            self.beat = snapshot.session_beat;
        }
        Some(true)
    }

    pub(crate) fn arrangement_callback_playing(&self) -> bool {
        self.output.as_ref().is_some_and(|output| {
            let snapshot = output.snapshot();
            snapshot.playing
                && !snapshot.closed
                && !snapshot.faulted
                && !snapshot.render_faulted
                && !output.status().needs_reconnect
        })
    }

    pub(crate) fn stop_arrangement_bus(&mut self, frame: u64, beat: f64) {
        self.transport_changed();
        self.arrangement_bus_recording = false;
        self.external_midi.playing(false);
        if let Some(output) = &mut self.output {
            output.control().stop_at(frame);
        }
        self.playing = false;
        self.beat = beat;
        self.peak = [0.0; 2];
    }
}

impl Playback {
    #[cfg(test)]
    pub(crate) fn capture_active_session_slots(
        &mut self,
    ) -> Result<ndms_realtime::SessionPass, String> {
        let stamp = self
            .graph_target
            .ok_or("The playback recording clock is unavailable.")?;
        let output = self
            .output
            .as_mut()
            .ok_or("The playback recording clock is unavailable.")?;
        output
            .control()
            .start_session_pass(stamp)
            .map_err(|error| error.to_string())
    }
}

impl Playback {
    pub(crate) fn slot_recording_clock(
        &mut self,
        session: &ndms_session::ProjectSession,
    ) -> Option<ndms_realtime::Snapshot> {
        let snapshot = self.slot_start_clock(session)?;
        snapshot.playing.then_some(snapshot)
    }

    pub(crate) fn slot_start_clock(
        &mut self,
        session: &ndms_session::ProjectSession,
    ) -> Option<ndms_realtime::Snapshot> {
        self.input_clock()?;
        let snapshot = self.output.as_mut()?.control().snapshot();
        (snapshot.stamp == super::stamp(session) && snapshot.session_available).then_some(snapshot)
    }

    pub(crate) fn live_slot_take_clock(
        &mut self,
        session: &ndms_session::ProjectSession,
        first: ndms_session::Stamp,
    ) -> Option<ndms_realtime::Snapshot> {
        // A sibling's landing changes only Session gates. Its graph may still be preparing.
        self.take_clock(first.revision, super::stamp(session))
            .filter(|clock| clock.session_available)
    }

    /// The clock of a take that continues from revision `first` while `expected` is prepared.
    /// The outgoing graph keeps playing if that preparation fails.
    pub(super) fn take_clock(
        &mut self,
        first: u64,
        expected: ndms_realtime::GraphStamp,
    ) -> Option<ndms_realtime::Snapshot> {
        let output = self.output.as_mut()?;
        let clock = output.control().snapshot();
        (self.graph_target.is_some_and(|target| {
            target.generation == expected.generation && target.revision <= expected.revision
        }) && clock.stamp.generation == expected.generation
            && (first..=expected.revision).contains(&clock.stamp.revision)
            && !clock.closed
            && !clock.faulted
            && !clock.render_faulted
            && !output.status().needs_reconnect)
            .then_some(clock)
    }

    pub(crate) fn hold_slot_recording_transport(&mut self) {
        self.transport_changed();
    }

    pub(crate) fn slot_count_pending(&mut self) -> bool {
        self.output
            .as_mut()
            .is_some_and(|output| output.control().count_in_pending())
    }

    pub(crate) fn start_slot_count_in(
        &mut self,
        session: &ndms_session::ProjectSession,
        plan: ndms_session::SessionTakePlan,
        count_in: SlotCountIn,
        clock: ndms_io::RecordingClock,
    ) -> Result<(), String> {
        let snapshot = self
            .slot_start_clock(session)
            .filter(|snapshot| {
                !snapshot.playing
                    && snapshot.position == plan.start_frame
                    && snapshot.sample_rate == f64::from(plan.rate)
                    && !self.playing
            })
            .ok_or("Playback changed before the Session recording started.")?;
        let output = self.output.as_mut().expect("clock has output");
        let mixer = output.clocked_count_in_mixer(
            clock,
            (count_in.clone()).mixer(plan.rate, self.click_sounds.clone()),
        );
        output
            .control()
            .play_after_session_count_in(
                snapshot.stamp,
                snapshot.position,
                (plan.track_index, plan.scene),
                count_in.clock.clone(),
                mixer,
            )
            .map_err(|error| error.to_string())?;
        self.count_in = Some(count_in);
        self.external_midi.playing(true);
        self.transport_changed();
        self.playing = true;
        self.error = None;
        Ok(())
    }

    pub(crate) fn cancel_slot_count_in(&mut self, plan: ndms_session::SessionTakePlan) {
        if let Some(output) = &mut self.output {
            let control = output.control();
            let current = control.snapshot();
            if current.stamp.generation != plan.stamp.generation {
                return;
            }
            control.stop_at(current.position);
        }
        self.playing = false;
        self.external_midi.playing(false);
    }

    /// Launch the empty slot of a take on a track that plays a clip or waits for one.
    /// Other tracks have nothing to stop, so their takes need no launch.
    pub(crate) fn queue_recording_boundary(
        &mut self,
        session: &ndms_session::ProjectSession,
        plan: ndms_session::SessionTakePlan,
        quantized: bool,
    ) -> Result<Option<ndms_realtime::SessionRequestId>, String> {
        // An overdub plays the clip that it adds to, so it launches from an idle track too.
        if plan.overdub_length().is_none()
            && self
                .slots
                .get(&plan.track_index)
                .is_none_or(|slot| slot.active.is_none() && slot.pending.is_none())
        {
            return Ok(None);
        }
        let slot = [(plan.track_index, plan.scene)];
        self.queue_recording_boundaries(session, plan, &slot, quantized)
            .map(Some)
    }

    /// The callback launches every slot on one quantum and reports its frame.
    pub(crate) fn queue_recording_boundaries(
        &mut self,
        session: &ndms_session::ProjectSession,
        plan: ndms_session::SessionTakePlan,
        slots: &[(usize, usize)],
        quantized: bool,
    ) -> Result<ndms_realtime::SessionRequestId, String> {
        let snapshot = self
            .slot_recording_clock(session)
            .filter(|snapshot| snapshot.device_rate() == Some(plan.rate))
            .ok_or("Playback changed before the Session recording started.")?;
        let request = self
            .output
            .as_mut()
            .expect("clock has output")
            .control()
            .queue_recording_boundaries(snapshot.stamp, slots, quantized)
            .map_err(|error| error.to_string())?;
        self.studio_requests
            .insert(request, Some(super::StudioRequest::RecordingBoundary));
        Ok(request)
    }

    pub(crate) fn recording_boundary_outcome(
        &mut self,
        request: ndms_realtime::SessionRequestId,
    ) -> Option<ndms_realtime::SessionOutcome> {
        self.output
            .as_mut()?
            .control()
            .recording_boundary_outcome(request)
    }

    /// Withdraw launches that the callback has not reached. The callback has chosen the start
    /// frame of a plan that is `placed`.
    pub(crate) fn cancel_recording_boundaries(
        &mut self,
        plan: ndms_session::SessionTakePlan,
        queued: ndms_session::Stamp,
        placed: bool,
        slots: &[(usize, usize)],
    ) {
        if let Some(output) = &mut self.output {
            let control = output.control();
            let snapshot = control.snapshot();
            // Sibling commits keep the same track order while the replacement graph is in flight.
            let target = control.requested_stamp();
            if (!placed
                || crate::record::elapsed(&plan, &snapshot)
                    .is_some_and(|frame| frame <= plan.start_frame))
                && snapshot.stamp.generation == plan.stamp.generation
                && queued.generation == plan.stamp.generation
                && target.generation == plan.stamp.generation
                && (queued.revision..=plan.stamp.revision).contains(&target.revision)
                && let Ok(request) = control.cancel_recording_boundaries(target, slots)
            {
                self.studio_requests
                    .insert(request, Some(super::StudioRequest::RecordingBoundary));
            }
        }
    }

    pub(crate) fn relaunch_recorded_slot(
        &mut self,
        session: &ndms_session::ProjectSession,
        track: ndms_session::TrackId,
        scene: usize,
    ) -> Result<u64, String> {
        let Some(snapshot) = self.slot_recording_clock(session) else {
            return Err("Current Session playback is unavailable.".into());
        };
        let index = session
            .track_index(track)
            .ok_or("Recording track is unavailable.")?;
        let request = self
            .output
            .as_mut()
            .expect("clock has output")
            .control()
            .queue_slot_immediate(snapshot.stamp, index, scene)
            .map_err(|error| error.to_string())?;
        self.transport_changed();
        self.studio_requests.insert(request, None);
        Ok(snapshot.position + snapshot.looped_frames)
    }

    pub(crate) fn follow_recorded_slot(
        &mut self,
        session: &ndms_session::ProjectSession,
        follow: ndms_session::SessionTakeFollow,
    ) -> Result<(), String> {
        let Some(snapshot) = self.slot_recording_clock(session) else {
            return Err("Current Session playback is unavailable.".into());
        };
        let request = self
            .output
            .as_mut()
            .expect("clock has output")
            .control()
            .queue_landing_scene(snapshot.stamp, follow.scene, follow.quantum)
            .map_err(|error| error.to_string())?;
        self.studio_requests.insert(request, None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_engine::{ClickDestination, Renderer};
    use ndms_media::Audio;
    use ndms_session::{ProjectSession, SessionTakePlan};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn f0859_master_monitor_is_silent_and_auto_plays_clips() {
        use super::super::{GraphChange, GraphDestination, prepare_graph, stamp};

        let fixture = tempfile::tempdir().unwrap();
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.125]; 2_048],
        }
        .write_wav(&fixture.path().join("monitor.wav"))
        .unwrap();
        let ctx = eframe::egui::Context::default();
        let playback = Playback::default();
        let center = std::f32::consts::FRAC_1_SQRT_2;
        for (monitor, expected) in [(true, [0.25, -0.125]), (false, [0.5, -0.25])] {
            let session = ProjectSession::new(
                ProjectDocument::new()
                    .with_asset_roots(&[fixture.path().to_owned()])
                    .unwrap()
                    .with_manifest(json!({
                        "formatVersion": 39,
                        "tracks": [
                            {"type": 0, "audioClips": [{"sample": "monitor.wav"}]},
                            {"type": 0, "recordInput": -1, "monitor": monitor,
                                "audioClips": [{"sample": "monitor.wav"}]},
                            {"type": 0, "monitor": true, "inputFirst": 2, "inputWidth": 2}
                        ]
                    }))
                    .unwrap(),
            );
            let job = prepare_graph(
                &ctx,
                &session,
                playback.hosted_plan(&session).unwrap(),
                48_000,
                Some(128),
                Vec::new(),
                GraphDestination::Publish {
                    beat: 0.0,
                    change: GraphChange::Edit,
                },
            )
            .unwrap();
            let (target, graph) = job
                .result
                .recv_timeout(std::time::Duration::from_secs(4))
                .unwrap();
            assert_eq!(target, stamp(&session));
            let (mut graph, _) = graph.unwrap();
            let route = ndms_engine::HardwareMonitorRoute {
                track_id: session.track_id(2).unwrap().into(),
                first_channel: 1,
                width: 2,
            };
            assert_eq!(graph.renderer.hardware_monitor_track(route), Some(2));
            assert_eq!(
                graph
                    .renderer
                    .hardware_monitor_track(ndms_engine::HardwareMonitorRoute {
                        first_channel: 0,
                        ..route
                    }),
                None
            );
            graph.renderer.seek(1_024);
            let mut frames = [[0.0; 2]; 16];
            graph.renderer.process(&mut frames);
            assert_eq!(frames, [expected.map(|sample| sample * center); 16]);
            assert_eq!(
                session.document().manifest()["tracks"][1]["monitor"],
                monitor
            );
        }
    }

    #[test]
    fn f0885_cancel_after_sibling_commit_reaches_the_graph_running_the_track() {
        let session=ProjectSession::new(ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120},"sceneCount":2,"session":{"launchQuant":4},
            "tracks":[{"type":1,"armed":true,"instrument":{"kind":0},
                "sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[{"pitch":60,"length":0.5}]}]}]
        })).unwrap());
        let mut p = Playback::default();
        p.connect_recording_test_clock(&session);
        p.play_recording_test_clock();
        let graph = super::super::stamp(&session);
        let control = p.output.as_mut().unwrap().control();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while control.snapshot().position < 128 {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        control.queue_slot_immediate(graph, 0, 0).unwrap();
        while !control.snapshot().session_slots_active {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let clock = control.snapshot();
        let plan = SessionTakePlan::new(
            &session,
            session.track_id(0).unwrap(),
            1,
            clock.device_rate().unwrap(),
            clock.position,
        )
        .unwrap();
        p.slots.insert(
            0,
            super::super::SlotState {
                active: Some(0),
                pending: None,
                position_millibeats: None,
                frame: 0,
                current: true,
            },
        );
        let boundary = p
            .queue_recording_boundary(&session, plan, true)
            .unwrap()
            .unwrap();
        let cancel = |p: &mut Playback, stamp, queued| {
            let mut plan = plan;
            plan.stamp = stamp;
            p.cancel_recording_boundaries(plan, queued, true, &[(0, 1)]);
        };
        let mut newer = plan.stamp;
        newer.revision += 1;
        cancel(&mut p, newer, newer);
        assert_eq!(
            p.studio_requests.len(),
            1,
            "an older graph must not cancel a new track"
        );
        cancel(&mut p, newer, plan.stamp);
        let request = *p
            .studio_requests
            .keys()
            .find(|id| **id != boundary)
            .expect("cancel must reach running graph");
        let control = p.output.as_mut().unwrap().control();
        loop {
            assert!(std::time::Instant::now() < until);
            if let Some(receipt) = control.poll_session_receipt()
                && receipt.id == request
            {
                assert!(matches!(
                    receipt.outcome,
                    ndms_realtime::SessionOutcome::SlotCanceled {
                        track: 0,
                        was_pending: true
                    }
                ));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// TransportViewModel.cs 396-405 and RenderSessionAndMonitor.cpp 639-665: beats of the
    /// signature at the start, counted up to −1.last. The sounding beat counts as left.
    #[test]
    fn a_count_in_reads_as_negative_bars_of_the_signature_at_its_start() {
        let session = |transport: Value| {
            ProjectSession::new(
                ProjectDocument::new()
                    .with_manifest(json!({"formatVersion": 39, "transport": transport}))
                    .unwrap(),
            )
        };
        let read = |session: &ProjectSession, start: f64, bars: u8, beat_frames: u64| {
            let count = SlotCountIn::new(session, start, 120.0, 48_000, bars).unwrap();
            assert_eq!(count.frames % beat_frames, 0);
            (0..count.frames / beat_frames)
                .map(|beat| {
                    let first = count.frames - beat * beat_frames;
                    let shown = count.readout(first);
                    assert_eq!(count.readout(first - beat_frames + 1), shown);
                    shown.replace('\u{2212}', "-")
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        let four = session(json!({"bpm": 120}));
        assert_eq!(
            read(&four, 0.0, 2, 24_000),
            "-2.1 -2.2 -2.3 -2.4 -1.1 -1.2 -1.3 -1.4"
        );
        let eighths = session(json!({
            "bpm": 120, "timeSigNumerator": 7, "timeSigDenominator": 8
        }));
        assert_eq!(
            read(&eighths, 0.0, 1, 12_000),
            "-1.1 -1.2 -1.3 -1.4 -1.5 -1.6 -1.7"
        );
        // Eight clicks a bar still read as the marker's three beats.
        let marked = session(json!({"bpm": 120, "meterMarkers": [
            {"bar": 0, "numerator": 4, "denominator": 4},
            {"bar": 1, "numerator": 3, "denominator": 4, "clickCount": 8}
        ]}));
        assert_eq!(read(&marked, 0.0, 1, 24_000), "-1.1 -1.2 -1.3 -1.4");
        assert_eq!(read(&marked, 4.0, 1, 24_000), "-1.1 -1.2 -1.3");
    }

    #[test]
    fn arrangement_count_in_routes_click_to_cue_and_keeps_it_out_of_the_bus_take() {
        let rate = 48_000;
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "transport": {"bpm": 120, "metronomeOn": true, "meterMarkers": [
                        {"bar": 0, "numerator": 4, "denominator": 4},
                        {"bar": 1, "numerator": 7, "denominator": 8}
                    ]},
                    "tracks": [{"type": 0, "armed": true, "recordInput": -1}]
                }))
                .unwrap(),
        );
        let stamp = super::super::stamp(&session);
        let mut renderer = Renderer::prepare(session.document(), rate).unwrap();
        assert!(renderer.set_click_output(ClickDestination::Cue, 0.5));
        let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp);
        let mut bus = control
            .start_bus_capture(stamp, ndms_engine::NodeId::Master, 64)
            .unwrap();
        let count_in = SlotCountIn::new(&session, 4.5, 120.0, rate, 1).unwrap();
        assert_eq!(count_in.frames, 84_000);
        let sound = Some(Arc::new(Audio {
            sample_rate: rate,
            frames: vec![[0.5; 2]],
        }));
        let callback = |_, _, _, _: &mut [[f32; 2]]| {};
        control
            .play_after_arrangement_count_in(
                stamp,
                108_000,
                count_in.frames,
                count_in.mixer(rate, [sound.clone(), sound]),
            )
            .unwrap();
        let mut prefix = vec![0.0; 83_997 * 4];
        audio.process_interleaved_with_cue(&mut prefix, 4, [0, 1, 2, 3], |x| x, callback);
        assert_eq!(&prefix[..4], &[0.0, 0.0, 0.25, 0.25]);
        assert_eq!(control.snapshot().position, 108_000);
        assert_eq!(control.count_in_remaining(), 3);
        assert_eq!(bus.available_frames(), 0);

        let mut pcm = [[1.0; 2]; 8];
        audio.process_interleaved_with_cue(&mut [0.0; 32], 4, [0, 1, 2, 3], |x| x, callback);
        assert_eq!(control.snapshot().position, 108_005);
        assert_eq!(bus.read(&mut pcm), 5);
        assert_eq!(pcm[..5], [[0.0; 2]; 5]);
    }

    #[test]
    fn session_count_in_uses_destination_meter_and_starts_on_the_remainder_of_its_callback() {
        let rate = 48_000;
        let session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120, "metronomeOn": true, "meterMarkers": [
                {"bar": 0, "numerator": 4, "denominator": 4},
                {"bar": 1, "numerator": 7, "denominator": 8, "clickCount": 3, "clickAccents": 18}
            ]},
            "session": {"launchQuant": 4},
            "tracks": [{"type":1, "armed":true, "instrument":{"kind":0}}]
        })).unwrap());
        let stamp = crate::playback::stamp(&session);
        let mut renderer = Renderer::prepare(session.document(), rate).unwrap();
        assert!(renderer.set_click_output(ClickDestination::Cue, 0.5));
        let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp);
        control.seek(108_000);
        audio.process(&mut [[0.; 2]; 1]);
        let count = SlotCountIn::new(&session, 4.5, 120., rate, 1).unwrap();
        assert_eq!(count.frames, 84_000);
        let plan = SessionTakePlan::from_stop(
            &session,
            session.track_id(0).unwrap(),
            0,
            rate,
            108_000,
            count.frames,
        )
        .unwrap();
        assert_eq!(plan.start_beat, 4.5);
        let impulse = |amplitude| {
            Some(Arc::new(Audio {
                sample_rate: rate,
                frames: vec![[amplitude; 2]],
            }))
        };
        control
            .play_after_session_count_in(
                stamp,
                plan.start_frame,
                (0, 0),
                count.frames,
                count.mixer(rate, [impulse(0.25), impulse(0.75)]),
            )
            .unwrap();

        let mut output = vec![0.; 83_997 * 4];
        audio.process_interleaved_with_cue(&mut output, 4, [0, 1, 2, 3], |n| n, |_, _, _, _| {});
        assert_eq!(control.count_in_remaining(), 3);
        assert_eq!(control.snapshot().position, 108_000);
        assert!(!control.snapshot().playing);
        assert_eq!(&output[..4], &[0., 0., 0.375, 0.375]);
        assert_eq!(&output[28_000 * 4..28_000 * 4 + 4], &[0.; 4]);
        assert_eq!(&output[56_000 * 4..56_000 * 4 + 4], &[0., 0., 0.125, 0.125]);

        let mut tail = [0.; 4 * 8];
        let mut spans = [None; 2];
        let mut seen = 0;
        audio.process_interleaved_with_cue(
            &mut tail,
            4,
            [0, 1, 2, 3],
            |n| n,
            |_, frame, playing, samples| {
                spans[seen] = Some((frame, playing, samples.len()));
                seen += 1;
            },
        );
        assert_eq!(spans, [Some((108_000, false, 3)), Some((108_000, true, 5))]);
        assert_eq!(control.snapshot().position, 108_005);
    }
}
