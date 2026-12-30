// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::playback::{GraphChange, ListenerGraph, cv_monitors::CvReadback};
use crate::settings::loc;
use ndms_realtime::Snapshot;
use ndms_remote::Fader;

use ndms_scripts::{ListenerSpec, StopMode};
use ndms_transport::{MeterMap, TempoMap};
use serde_json::json;
use std::collections::VecDeque;

mod values;

const FAILURE_LIMIT: u8 = 3;

pub(crate) struct ListenerPlayback<'a> {
    pub(crate) scene: Option<&'a Snapshot>,
    pub(crate) cv: Option<CvReadback<'a>>,
}

pub(super) struct EventWatch {
    pub(super) listener: ListenerSession,
    pub(super) stamp: Stamp,
    playback: Playback,
    values: values::Watches,
    cv_stream: Option<Weak<()>>,
    pending: VecDeque<Invocation>,
    active: Option<usize>,
    selection: Option<Value>,
    status: Vec<ListenerStatus>,
    mix: Vec<(Fader, f64)>,
    graph: ListenerGraph,
}

#[derive(Clone, Default)]
struct ListenerStatus {
    failures: u8,
    last_error: String,
}

impl ListenerStatus {
    fn disabled(&self) -> bool {
        self.failures >= FAILURE_LIMIT
    }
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
    playing: bool,
    meter: Option<MeterMap>,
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
            playing: false,
            step: None,
            bpm: None,
            section: None,
            meter: (wants("bar") || wants("beat"))
                .then(|| MeterMap::from_manifest(manifest))
                .transpose()
                .map_err(|e| e.to_string())?,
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
        if self.playing != playing {
            self.playing = playing;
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
                .filter(|_| !meter.has_markers())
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
                session_clock.map_or_else(|| tempo.clock_bpm(position), |clock| clock.session_bpm);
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
        self.update_controls(session);
        Ok(())
    }

    fn update_controls(&mut self, session: &ProjectSession) {
        if let Some(preview) = self.listener.preview(session) {
            self.mix = mix_changes(session, preview);
            self.graph =
                ListenerGraph::changes(session, preview, self.listener.preview_tempo(session));
        }
    }

    pub(super) fn observe(
        &mut self,
        ctx: &Context,
        playing: bool,
        beat: f64,
        session_clock: Option<&Snapshot>,
    ) {
        if !self.status.iter().all(ListenerStatus::disabled) {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        if self.playback.playing != playing {
            self.listener.clear_preview();
            // An accepted launch can start playback before its handler is dispatched.
            let retain = |slot: usize| {
                let listener = &self.listener.listeners()[slot];
                (playing || listener.on_stop == StopMode::Keep)
                    && matches!(
                        listener.event.as_str(),
                        "clipLaunch"
                            | "sceneLaunch"
                            | "selection"
                            | "midiNote"
                            | "midiCc"
                            | "macro"
                            | "param"
                    )
            };
            self.pending.retain(|run| retain(run.slot));
            self.active = self.active.filter(|slot| retain(*slot));
        }
        self.playback
            .tick(playing, beat, session_clock, |event, payload| {
                Self::enqueue(
                    &self.listener,
                    &self.status,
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
        status: &[ListenerStatus],
        pending: &mut VecDeque<Invocation>,
        ctx: &Context,
        event: &str,
        payload: Value,
        value_key: Option<values::Key>,
    ) {
        for (slot, spec) in listener.listeners().iter().enumerate() {
            if !status[slot].disabled() && spec.matches(event, payload.as_object().unwrap()) {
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
            .any(|(i, l)| !self.status[i].disabled() && l.event == event)
    }

    fn input(&mut self, ctx: &Context, event: &str, payload: Value) {
        Self::enqueue(
            &self.listener,
            &self.status,
            &mut self.pending,
            ctx,
            event,
            payload,
            None,
        );
    }

    fn update_stream(&mut self, cv: Option<CvReadback<'_>>) {
        let next = cv.map(|readback| Arc::downgrade(readback.stream()));
        if let Some(previous) = self.cv_stream.take()
            && next.as_ref().is_none_or(|stream| !stream.ptr_eq(&previous))
        {
            self.values.reset_modulation(|key, slots| {
                self.pending.retain(|event| event.value_key != Some(key));
                self.active = self.active.filter(|slot| !slots.contains(slot));
            });
        }
        self.cv_stream = next;
    }

    fn observe_values(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        beat: Option<f64>,
        cv: Option<CvReadback<'_>>,
    ) {
        self.values.observe(session, beat, cv, |key, value| {
            if let Some(value) = value {
                Self::enqueue(
                    &self.listener,
                    &self.status,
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
            .horizontal_wrapped(|ui| {
                let stop = ui
                    .add(theme::quiet_button(loc("Stop event watch")))
                    .clicked();
                if running {
                    ui.spinner();
                }
                stop
            })
            .inner;
        show_listeners(ui, self.listener.listeners(), Some(self));
        if let Some(preview) = self.listener.preview(session) {
            ui.label(loc("Temporary project preview"));
            ui.label(loc(
                "Temporary changes clear on playback start, stop or watch exit.",
            ));
            let before = session.document().manifest();
            let after = preview.manifest();
            let transport = &after["transport"];
            if let Some(bpm) = self.listener.preview_tempo(session) {
                ui.label(format!("Preview tempo {bpm} BPM"));
            }
            if ["loopOn", "loopStart", "loopEnd"]
                .iter()
                .any(|&key| transport[key] != before["transport"][key])
            {
                if transport["loopOn"] == true {
                    ui.label(format!(
                        "Preview loop {} – {} beats",
                        transport["loopStart"], transport["loopEnd"]
                    ));
                } else {
                    ui.label(loc("Preview loop off"));
                }
            }
            for (index, track) in crate::song::array(&after["tracks"]).iter().enumerate() {
                let previous = &before["tracks"][index]["sends"];
                for (bus, level) in crate::song::array(&track["sends"]).iter().enumerate() {
                    if *level != previous[bus]
                        && let Some(value) = level.as_f64()
                    {
                        ui.label(format!(
                            "Track {} · Send {} · {value:.2}",
                            index + 1,
                            bus + 1
                        ));
                    }
                }
            }
        }
        stop.then_some(Intent::StopWatch)
    }
}

pub(super) fn show_listeners(ui: &mut Ui, specs: &[ListenerSpec], watch: Option<&EventWatch>) {
    ui.label(theme::strong(loc("Listens to"), 14.0));
    for (index, spec) in specs.iter().enumerate() {
        ui.add_space(4.0);
        let status = watch.map(|watch| &watch.status[index]);
        let state = match watch {
            None => "Off",
            Some(_) if status.is_some_and(ListenerStatus::disabled) => "Disabled",
            Some(watch) if watch.active == Some(index) => "Running",
            Some(watch)
                if watch
                    .pending
                    .iter()
                    .any(|invocation| invocation.slot == index) =>
            {
                "Queued"
            }
            Some(_) => "Listening",
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::strong(&spec.event, 13.0));
            ui.label(theme::secondary(state));
        });
        let condition = if spec.filter.is_empty() {
            "Any".to_owned()
        } else {
            spec.filter
                .iter()
                .map(|(key, value)| format!("{key} = {}", display_source(&value.to_string())))
                .collect::<Vec<_>>()
                .join(", ")
        };
        ui.label(format!("Condition: {condition}"));
        ui.label(match spec.on_stop {
            StopMode::Restore => "On stop: Restore",
            StopMode::Keep => "On stop: Keep",
        });
        if let Some(status) = status.filter(|status| status.failures > 0) {
            // ToolInspector.cs:135
            ui.colored_label(
                theme::role(if status.disabled() {
                    "Danger"
                } else {
                    "Warning"
                }),
                format!(
                    "Consecutive failures: {} / {FAILURE_LIMIT}",
                    status.failures
                ),
            );
            ui.add(egui::Label::new(theme::secondary(&status.last_error)).truncate())
                .on_hover_text(&status.last_error);
        }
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
    pub(crate) fn manual_controls(
        &mut self,
        session: &ProjectSession,
        commands: &[ndms_session::Command],
    ) {
        if let Some(watch) = &mut self.watch
            && watch.listener.release_manual_controls(session, commands)
        {
            watch.update_controls(session);
        }
    }

    // Use the same read-only view as playback. The project, history, clip data
    // and transport used for editing and saving stay on the original revision.
    pub(crate) fn show_listener_controls(
        &self,
        workspace: &mut crate::Workspace,
        was_visible: bool,
    ) -> bool {
        use crate::song::{array, track_palette_index, track_title};
        let preview = self
            .watch
            .as_ref()
            .and_then(|watch| watch.listener.preview(&workspace.session));
        if preview.is_none() && !was_visible {
            return false;
        }
        let document = preview.unwrap_or_else(|| workspace.session.document());
        let rows = array(&document.manifest()["tracks"]);
        for (index, (track, row)) in workspace.song.tracks.iter_mut().zip(rows).enumerate() {
            track.title = track_title(row, index);
            track.color = track_palette_index(rows, index);
            track.mute = row["mute"].as_bool().unwrap_or(false);
            track.solo = row["solo"].as_bool().unwrap_or(false);
            track.volume = row["volume"].as_f64().unwrap_or(1.);
            track.pan = row["pan"].as_f64().unwrap_or(0.);
        }
        preview.is_some()
    }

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

    pub(crate) fn listener_graph(&self, session: &ProjectSession) -> Option<&ListenerGraph> {
        let watch = self.watch.as_ref()?;
        watch.listener.preview(session)?;
        Some(&watch.graph)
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
        if self
            .review
            .as_ref()
            .and_then(|review| review.inspection.as_ref())
            .is_some_and(|inspection| !inspection.retains_tool_grants(&self.script_calls))
        {
            return Err("A tool grant ended. Inspect the script again.".into());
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
            cv_stream: None,
            status: vec![ListenerStatus::default(); listener.listeners().len()],
            pending: VecDeque::new(),
            active: None,
            selection: None,
            listener,
            stamp: session.stamp(),
            mix: Vec::new(),
            graph: ListenerGraph::default(),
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
        playback: Option<ListenerPlayback<'_>>,
        server: Option<&ndms_mcp::McpServer>,
        devices: &mut crate::devices_editor::DeviceEditor,
    ) -> GraphChange {
        let cv = playback.as_ref().and_then(|p| p.cv);
        if let Some(watch) = &mut self.watch {
            watch.update_stream(cv);
        }
        let clock = |session: &ProjectSession| {
            let transport = &session.document().manifest()["transport"];
            (
                session.tempo_overridden(),
                transport["bpm"].as_f64(),
                transport["loopOn"].as_bool(),
                transport["loopStart"].as_f64(),
                transport["loopEnd"].as_f64(),
            )
        };
        let before = self
            .pending
            .as_ref()
            .filter(|run| matches!(run.purpose, Purpose::Event))
            .map(|_| clock(session));
        self.poll_run(
            session,
            ctx,
            transport,
            playback.and_then(|p| p.scene),
            devices,
        );
        self.poll_midi_tools(session, ctx, transport, server);
        if let Some(watch) = &mut self.watch {
            watch.observe_values(
                session,
                ctx,
                transport.playing.then_some(transport.position_beats),
                cv,
            );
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
        match before {
            Some(before) if before != clock(session) => GraphChange::ListenerTempo,
            Some(_) => GraphChange::Routing,
            None => GraphChange::Replace,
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
            let error = error.to_string();
            let status = &mut watch.status[slot];
            status.failures += 1;
            let end = error.floor_char_boundary(error.len().min(OUTPUT_LIMIT));
            status.last_error = display_source(&error[..end]);
            if status.disabled() {
                watch.pending.retain(|item| item.slot != slot);
                watch.values.disable(slot);
            }
            self.feedback = Some(Err(error));
            return false;
        }
        watch.status[slot] = ListenerStatus::default();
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
                let tempo = session.document().manifest()["transport"]["bpm"].as_f64();
                let outcome = watch
                    .listener
                    .apply_event(&host, session, staged)
                    .map_err(|error| error.to_string())?;
                watch.refresh(session)?;
                let next = session.document().manifest()["transport"]["bpm"].as_f64();
                if watch.listener.listeners()[slot].event == "tempo" && tempo != next {
                    // A Keep handler's own tempo write is already accounted for.
                    watch.playback.bpm = next;
                }
                Ok(Completion::run(outcome, session.stamp() != before))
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
