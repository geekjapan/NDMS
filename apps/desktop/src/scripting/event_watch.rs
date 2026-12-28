// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_realtime::Snapshot;
use ndms_remote::Fader;

use ndms_scripts::ListenerSpec;
use ndms_transport::{MeterMap, TempoMap};
use serde_json::json;
use std::collections::VecDeque;

mod values;

const FAILURE_LIMIT: u8 = 3;

pub(super) struct EventWatch {
    pub(super) listener: ListenerSession,
    pub(super) stamp: Stamp,
    playback: Playback,
    values: values::Watches,
    pending: VecDeque<Invocation>,
    active: Option<usize>,
    selection: Option<Value>,
    failures: Vec<u8>,
    mix: Vec<(Fader, f64)>,
}

struct Invocation {
    slot: usize,
    payload: Value,
    value_key: Option<values::Key>,
}

pub(super) fn has_supported_listener(inspection: &ScriptInspection) -> bool {
    inspection.listeners.iter().any(|l| {
        matches!(
            l.event.as_str(),
            "transportStart"
                | "transportStop"
                | "beat"
                | "bar"
                | "tempo"
                | "section"
                | "midiNote"
                | "midiCc"
                | "clipLaunch"
                | "sceneLaunch"
                | "selection"
                | "macro"
                | "param"
        )
    })
}

struct Playback {
    playing: Option<bool>,
    meter: Option<MeterMap>,
    meter_lane: bool,
    step: Option<(u32, u32)>,
    tempo: Option<TempoMap>,
    bpm: Option<f64>,
    sections: Vec<ndms_session::Section>,
    section: Option<usize>,
}

impl Playback {
    fn new(session: &ProjectSession, specs: &[ListenerSpec]) -> Result<Self, String> {
        let wants = |event: &str| specs.iter().any(|listener| listener.event == event);
        let manifest = session.document().manifest();
        Ok(Self {
            playing: None,
            step: None,
            bpm: None,
            section: None,
            meter: (wants("bar") || wants("beat"))
                .then(|| MeterMap::from_manifest(manifest))
                .transpose()
                .map_err(|e| e.to_string())?,
            meter_lane: manifest["transport"]["meterMarkers"]
                .as_array()
                .is_some_and(|markers| !markers.is_empty()),
            tempo: wants("tempo")
                .then(|| session.playback_tempo())
                .transpose()
                .map_err(|e| e.to_string())?,
            sections: if wants("section") {
                ndms_scripts::listener_sections(session.document())?
            } else {
                Vec::new()
            },
        })
    }

    fn tick(
        &mut self,
        playing: bool,
        position: f64,
        session_clock: Option<&Snapshot>,
        mut emit: impl FnMut(&str, Value),
    ) {
        let position = session_clock.map_or(position, |clock| clock.session_beat);
        if self
            .playing
            .replace(playing)
            .is_some_and(|old| old != playing)
        {
            self.step = None;
            self.section = None;
            emit(
                if playing {
                    "transportStart"
                } else {
                    "transportStop"
                },
                json!({"beat":position}),
            );
        }
        if playing && let Some(meter) = &self.meter {
            let scene_meter = session_clock
                .filter(|_| !self.meter_lane)
                .and_then(|clock| clock.session_meter);
            let (bar, beat) = if let Some(meter) = scene_meter {
                // Match the Session metronome's phase at beat zero.
                let pulse = (position * f64::from(meter.denominator) / 4.0 + 1e-9).floor();
                let numerator = f64::from(meter.numerator);
                (
                    (pulse / numerator).floor() as u32,
                    (pulse % numerator) as u32,
                )
            } else {
                let bar = meter.bar_at_beat(position);
                let denominator = meter.at_beat(position).marker.denominator;
                let beat = ((position - meter.beat_at_bar(bar)).max(0.0) * f64::from(denominator)
                    / 4.0
                    + 1e-9)
                    .floor() as u32;
                (bar, beat)
            };
            let current = (bar, beat);
            let last = self.step.replace(current);
            if last != Some(current) {
                let payload = json!({"bar":bar.saturating_add(1),"beat":beat.saturating_add(1)});
                if last.map(|item| item.0) != Some(bar) {
                    emit("bar", payload.clone());
                }
                emit("beat", payload);
            }
        }
        if playing && !self.sections.is_empty() {
            let next = self.sections.iter().position(|row| {
                position >= row.start_beat && position < row.start_beat + row.length_beats
            });
            if next != self.section {
                for (index, entering) in [(self.section, false), (next, true)] {
                    if let Some(i) = index {
                        emit(
                            "section",
                            json!({"name":self.sections[i].name,"index":i,"entering":entering}),
                        );
                    }
                }
                self.section = next;
            }
        }
        if let Some(tempo) = &self.tempo {
            let bpm =
                session_clock.map_or_else(|| tempo.bpm_at(position), |clock| clock.session_bpm);
            if self
                .bpm
                .replace(bpm)
                .is_some_and(|old| (old - bpm).abs() > 1e-6)
            {
                emit("tempo", json!({"bpm":bpm}));
            }
        }
    }
}

impl EventWatch {
    pub(super) fn refresh(&mut self, session: &ProjectSession) -> Result<(), String> {
        if self.stamp != session.stamp() {
            let mut next = Playback::new(session, self.listener.listeners())?;
            next.playing = self.playback.playing;
            next.step = self.playback.step;
            next.bpm = self.playback.bpm;
            next.section = self.playback.section.filter(|&i| i < next.sections.len());
            self.playback = next;
            self.listener
                .refresh_preview(session)
                .map_err(|e| e.to_string())?;
            self.active = None;
            self.stamp = session.stamp();
        }
        self.mix = self
            .listener
            .preview(session)
            .map(|preview| mix_changes(session, preview))
            .unwrap_or_default();
        Ok(())
    }

    fn observe(
        &mut self,
        ctx: &Context,
        playing: bool,
        beat: f64,
        session_clock: Option<&Snapshot>,
    ) {
        if self
            .playback
            .playing
            .is_some_and(|previous| previous != playing)
        {
            self.listener.clear_preview();
            // An accepted launch can start playback before its handler is dispatched.
            let external = |slot: usize| {
                matches!(
                    self.listener.listeners()[slot].event.as_str(),
                    "clipLaunch"
                        | "sceneLaunch"
                        | "selection"
                        | "midiNote"
                        | "midiCc"
                        | "macro"
                        | "param"
                )
            };
            self.pending.retain(|run| external(run.slot));
            self.active = self.active.filter(|slot| external(*slot));
        }
        self.playback
            .tick(playing, beat, session_clock, |event, payload| {
                Self::enqueue(
                    &self.listener,
                    &self.failures,
                    &mut self.pending,
                    ctx,
                    event,
                    payload,
                    None,
                );
            });
    }

    fn enqueue(
        listener: &ListenerSession,
        failures: &[u8],
        pending: &mut VecDeque<Invocation>,
        ctx: &Context,
        event: &str,
        payload: Value,
        value_key: Option<values::Key>,
    ) {
        for (slot, spec) in listener.listeners().iter().enumerate() {
            if failures[slot] < FAILURE_LIMIT && spec.matches(event, payload.as_object().unwrap()) {
                if let Some(queued) = pending.iter_mut().find(|run| run.slot == slot) {
                    queued.payload = payload.clone();
                    queued.value_key = value_key;
                } else {
                    pending.push_back(Invocation {
                        slot,
                        payload: payload.clone(),
                        value_key,
                    });
                }
                ctx.request_repaint();
            }
        }
    }

    fn wants(&self, event: &str) -> bool {
        self.listener
            .listeners()
            .iter()
            .enumerate()
            .any(|(i, l)| self.failures[i] < FAILURE_LIMIT && l.event == event)
    }

    fn input(&mut self, ctx: &Context, event: &str, payload: Value) {
        Self::enqueue(
            &self.listener,
            &self.failures,
            &mut self.pending,
            ctx,
            event,
            payload,
            None,
        );
    }

    fn observe_values(&mut self, session: &ProjectSession, ctx: &Context) {
        self.values.observe(session, |key, value| {
            if let Some(value) = value {
                Self::enqueue(
                    &self.listener,
                    &self.failures,
                    &mut self.pending,
                    ctx,
                    key.event(),
                    key.payload(value),
                    Some(key),
                );
            } else {
                self.pending.retain(|run| run.value_key != Some(key));
            }
        });
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
        running: bool,
    ) -> Option<Intent> {
        let stop = ui
            .horizontal(|ui| {
                let stop = ui.add(theme::quiet_button("Stop event watch")).clicked();
                if running {
                    ui.spinner();
                }
                ui.label("Watching script events");
                for (index, spec) in self.listener.listeners().iter().enumerate() {
                    if self.failures[index] >= FAILURE_LIMIT {
                        ui.colored_label(
                            theme::WARNING,
                            format!("{} disabled after 3 errors", spec.event),
                        );
                    }
                }
                stop
            })
            .inner;
        if let Some(preview) = self.listener.preview(session) {
            ui.label("Temporary project preview");
            if !self.mix.is_empty() {
                ui.label("Track volume and pan changes are live until playback stops.");
            }
            let tempo = &preview.manifest()["transport"]["bpm"];
            if tempo != &session.document().manifest()["transport"]["bpm"]
                && let Some(bpm) = tempo.as_f64()
            {
                ui.label(format!("Preview tempo {bpm} BPM"));
            }
        }
        stop.then_some(Intent::StopWatch)
    }
}

fn mix_changes(session: &ProjectSession, preview: &ProjectDocument) -> Vec<(Fader, f64)> {
    let mut changes = Vec::new();
    let tracks = &session.document().manifest()["tracks"];
    // Listener commands cannot insert, remove or reorder tracks.
    let Some(after) = preview.manifest()["tracks"].as_array() else {
        return changes;
    };
    if tracks.as_array().map(Vec::len) != Some(after.len()) {
        return changes;
    }
    for (index, track) in after.iter().enumerate() {
        let Some(id) = session.track_id(index) else {
            continue;
        };
        for (key, target) in [("volume", Fader::Volume(id)), ("pan", Fader::Pan(id))] {
            if track[key] != tracks[index][key]
                && let Some(value) = track[key].as_f64()
            {
                changes.push((target, value));
            }
        }
    }
    changes
}

impl ScriptPanel {
    pub(crate) fn midi_event(
        &mut self,
        ctx: &Context,
        track: Option<ndms_session::TrackId>,
        note: bool,
        channel: u8,
        number: u8,
        value: u8,
    ) {
        let event = if note { "midiNote" } else { "midiCc" };
        let Some(watch) = self.watch.as_mut().filter(|watch| watch.wants(event)) else {
            return;
        };
        let track = track
            .and_then(|id| i64::try_from(u64::from(id)).ok())
            .unwrap_or(-1);
        let channel = channel + 1;
        let payload = if note {
            json!({"track":track,"channel":channel,"pitch":number,"velocity":value,"on":value>0})
        } else {
            json!({"track":track,"channel":channel,"cc":number,"value":value})
        };
        watch.input(ctx, event, payload);
    }

    pub(crate) fn launched(&mut self, ctx: &Context, action: crate::studio::StudioPlayback) {
        use crate::studio::StudioPlayback;
        let Some(watch) = &mut self.watch else { return };
        match action {
            StudioPlayback::LaunchScene(scene) => {
                watch.input(ctx, "sceneLaunch", json!({"scene":scene}))
            }
            StudioPlayback::LaunchSlot { track, scene }
            | StudioPlayback::LaunchSlotWithVelocity { track, scene, .. } => {
                watch.input(ctx, "clipLaunch", json!({"track":track,"scene":scene}))
            }
            _ => (),
        }
    }

    pub(crate) fn selection_changed(&mut self, ctx: &Context, workspace: &crate::Workspace) {
        let Some(watch) = self.watch.as_mut().filter(|watch| watch.wants("selection")) else {
            return;
        };
        let next = workspace
            .arrangement
            .listener_selection(&workspace.session, &workspace.song);
        if let Some(previous) = watch.selection.replace(next.clone())
            && previous != next
        {
            watch.input(ctx, "selection", next);
        }
    }

    pub(crate) fn mix_previews(&self, session: &ProjectSession) -> &[(Fader, f64)] {
        self.watch
            .as_ref()
            .filter(|watch| watch.listener.preview(session).is_some())
            .map_or(&[], |watch| watch.mix.as_slice())
    }

    pub(super) fn start_event_watch(&mut self, session: &ProjectSession) -> Result<(), String> {
        if self.busy() {
            return Err("A script or event watch is already running.".into());
        }
        let review = self.verified_review(session)?;
        let host = review
            .approval
            .as_ref()
            .ok_or("Approve these bytes first.")?;
        let inspection = review
            .inspection
            .as_ref()
            .filter(|inspection| has_supported_listener(inspection))
            .ok_or("Inspect an approved script with supported listeners first.")?;
        let listener = host
            .start_listeners(session, &review.bundle, inspection)
            .map_err(|error| error.to_string())?;
        self.watch = Some(EventWatch {
            playback: Playback::new(session, listener.listeners())?,
            values: values::Watches::new(session, listener.listeners()),
            failures: vec![0; listener.listeners().len()],
            pending: VecDeque::new(),
            active: None,
            selection: None,
            listener,
            stamp: session.stamp(),
            mix: Vec::new(),
        });
        Ok(())
    }

    pub(crate) fn stop_event_watch(&mut self) {
        if let Some(mut watch) = self.watch.take() {
            watch.listener.stop();
            self.feedback = None;
        }
    }

    pub(crate) fn poll_with_transport(
        &mut self,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
        session_clock: Option<&Snapshot>,
        server: Option<&ndms_mcp::McpServer>,
    ) {
        if let Some(watch) = &mut self.watch {
            watch.observe(
                ctx,
                transport.playing,
                transport.position_beats,
                session_clock,
            );
        }
        self.poll_run(session, ctx, transport);
        self.poll_midi_tools(session, ctx, transport, server);
        if let Some(watch) = &mut self.watch {
            watch.observe_values(session, ctx);
        }
        if self.pending.is_none()
            && let Some(watch) = &mut self.watch
            && let Some(event) = watch.pending.pop_front()
            && let Err(error) = self.run_event(session, ctx, event, transport)
        {
            self.revoke_review();
            self.feedback = Some(Err(error));
            ctx.request_repaint();
        }
    }

    fn run_event(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        event: Invocation,
        transport: ScriptTransport,
    ) -> Result<(), String> {
        let review = self.verified_review(session)?;
        let host = review
            .approval
            .clone()
            .ok_or("Script approval was revoked.")?;
        let samples = review.share_samples.clone();
        let watch = self.watch.as_mut().ok_or("Event watch has stopped.")?;
        if let Some(run) = watch
            .listener
            .prepare_listener(&host, session, event.slot, event.payload)
            .map_err(|error| error.to_string())?
        {
            self.feedback = None;
            watch.active = Some(event.slot);
            self.pending = Some(Pending::spawn(
                session,
                ctx,
                host,
                run.with_transport(session, transport)
                    .and_then(|run| samples::attach(run, samples.as_ref()))
                    .map_err(|error| error.to_string())?,
                watch.listener.cancellation().clone(),
                Purpose::Event,
                super::RunInputs::default(),
            )?);
            ctx.request_repaint();
        }
        Ok(())
    }

    pub(super) fn finish_event(
        &mut self,
        session: &mut ProjectSession,
        result: Result<StagedRun, ScriptError>,
    ) -> bool {
        let Some(watch) = &mut self.watch else {
            return false;
        };
        let Some(slot) = watch.active.take() else {
            return false;
        };
        if let Err(error @ (ScriptError::Rejected(_) | ScriptError::Timeout)) = result {
            watch.failures[slot] += 1;
            if watch.failures[slot] >= FAILURE_LIMIT {
                watch.pending.retain(|item| item.slot != slot);
                watch.values.disable(slot);
            }
            self.feedback = Some(Err(error.to_string()));
            return false;
        }
        watch.failures[slot] = 0;
        let before = session.stamp();
        let result = result
            .map_err(|error| error.to_string())
            .and_then(|staged| {
                let host = self
                    .verified_review(session)?
                    .approval
                    .clone()
                    .ok_or("Script approval was revoked.")?;
                let watch = self.watch.as_mut().ok_or("Event watch has stopped.")?;
                let outcome = watch
                    .listener
                    .apply_event(&host, session, staged)
                    .map_err(|error| error.to_string())?;
                if watch.playback.playing == Some(false) {
                    watch.listener.clear_preview();
                }
                watch.refresh(session)?;
                Ok(Completion {
                    outcome,
                    edited: session.stamp() != before,
                })
            });
        if result.is_err() {
            self.stop_event_watch();
        }
        self.feedback = Some(result);
        session.stamp() != before
    }
}

#[cfg(test)]
mod clock_tests;
