// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::playback::{GraphChange, ListenerGraph, cv_monitors::CvReadback};
use crate::settings::{Translation, loc};
use ndms_realtime::Snapshot;
use ndms_remote::Fader;

use ndms_scripts::{ListenerOverlay, ListenerSpec, StopMode};
use ndms_transport::{MeterMap, TempoMap};
use serde_json::json;
use std::collections::VecDeque;

mod values;

const FAILURE_LIMIT: u8 = 3;
/// Each listening script has a process of its own that lasts until it stops. Nota keeps them all in
/// one process and has no such number, so this only bounds what one project can hold: about 0.5 GiB
/// of script memory at 16 MiB each.
pub(super) const MAX_LISTENING: usize = 32;
static NEXT_WATCH: AtomicU64 = AtomicU64::new(1);

pub(crate) struct ListenerPlayback<'a> {
    pub(crate) scene: Option<&'a Snapshot>,
    pub(crate) cv: Option<CvReadback<'a>>,
}

/// Every script that listens. Nota gives runs and handlers one queue, and one handler works at
/// a time in the order of its events: ScriptHost.Listeners.cs 166-205.
#[derive(Default)]
pub(super) struct Listening {
    pub(super) watches: Vec<EventWatch>,
    overlay: ListenerOverlay,
    playback: Option<Playback>,
    stamp: Option<Stamp>,
    cv_stream: Option<Weak<()>>,
    selection: Option<Value>,
    queue: VecDeque<Queued>,
    run: Option<HandlerRun>,
    /// A take is being recorded. Its events do not reach the listeners.
    paused: bool,
    /// Edits that stay in the project wait until its revision may change.
    hold_edits: bool,
    /// The result of the last handler, for the panel of its script.
    last: Option<(u64, Result<Completion, String>)>,
    /// Scripts that the owner stopped by hand. They wait for the owner to start them again.
    stopped: Vec<BundleScript>,
    mix: Vec<(Fader, f64)>,
    graph: ListenerGraph,
}

/// One script that listens, with the approval and the samples that its handlers may use.
pub(super) struct EventWatch {
    id: u64,
    listener: ListenerSession,
    host: ScriptHost,
    inspection: Arc<ScriptInspection>,
    samples: Option<Arc<SamplePublication>>,
    values: values::Watches,
    status: Vec<ListenerStatus>,
}

struct HandlerRun {
    watch: u64,
    slot: usize,
    value_key: Option<values::Key>,
    pending: Pending,
    /// A finished handler waits here while an open dialog holds the project's revision.
    done: Option<Result<StagedRun, ScriptError>>,
    /// What the handler followed is gone, so its result no longer counts.
    discarded: bool,
}

enum Queued {
    /// Playback started. The edits made before it stay in the project.
    Started,
    /// Playback stopped. The edits made since the start go back.
    Stopped,
    Handler(Invocation),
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
    watch: u64,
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

impl Playback {
    /// Take the state of the clock that this one replaces, so that nothing starts twice.
    fn resume(mut self, previous: &Self) -> Self {
        self.playing = previous.playing;
        self.step = previous.step;
        self.bpm = previous.bpm;
        self.section = previous.section.filter(|&i| i < self.sections.len());
        self
    }
}

impl EventWatch {
    fn wants(&self, slot: usize, event: &str) -> bool {
        !self.status[slot].disabled() && self.listener.listeners()[slot].event == event
    }

    pub(super) fn bundle(&self) -> &BundleScript {
        self.listener.bundle()
    }
}

impl Listening {
    pub(super) fn find(&self, bundle: &BundleScript) -> Option<&EventWatch> {
        self.watches.iter().find(|watch| watch.bundle() == bundle)
    }

    fn specs(&self) -> Vec<ListenerSpec> {
        self.watches
            .iter()
            .flat_map(|watch| watch.listener.listeners())
            .cloned()
            .collect()
    }

    /// Read the meter, tempo and sections that some listener follows.
    fn follow(&mut self, session: &ProjectSession) -> Result<(), String> {
        if self.watches.is_empty() {
            self.playback = None;
            return Ok(());
        }
        let next = Playback::new(session, &self.specs())?;
        self.playback = Some(match &self.playback {
            Some(previous) => next.resume(previous),
            None => next,
        });
        self.stamp = Some(session.stamp());
        Ok(())
    }

    /// End the scripts that `keep` refuses. Their temporary edits go with them.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&EventWatch) -> bool) {
        self.retain_mut(|watch| keep(watch));
    }

    fn retain_mut(&mut self, mut keep: impl FnMut(&mut EventWatch) -> bool) {
        let before = self.watches.len();
        self.watches.retain_mut(|watch| {
            let kept = keep(watch);
            if !kept {
                watch.listener.stop();
            }
            kept
        });
        if before == self.watches.len() {
            return;
        }
        let watches = &self.watches;
        let live = |id: u64| watches.iter().any(|watch| watch.id == id);
        self.queue.retain(|item| match item {
            Queued::Handler(call) => live(call.watch),
            Queued::Started | Queued::Stopped => true,
        });
        self.run.take_if(|run| !live(run.watch));
        self.last.take_if(|(watch, _)| !live(*watch));
        if self.watches.is_empty() {
            *self = Self {
                stopped: std::mem::take(&mut self.stopped),
                hold_edits: self.hold_edits,
                ..Self::default()
            };
        }
    }

    /// Follow the current revision. A script whose source or permission ended stops here.
    fn refresh(&mut self, session: &ProjectSession) -> Result<(), String> {
        if self.stamp == Some(session.stamp())
            && self.watches.iter().all(|watch| watch.listener.is_current())
        {
            return Ok(());
        }
        self.retain(|watch| watch.listener.verify(session).is_ok());
        self.follow(session)?;
        self.overlay.refresh(session);
        self.update_controls(session);
        Ok(())
    }

    /// The same scripts after the open project was written. Their variables and edits stay.
    pub(super) fn after_save(mut self, session: &ProjectSession) -> Self {
        self.retain_mut(|watch| {
            watch.samples.is_none() && watch.listener.follow_save(session).is_ok()
        });
        self.stopped = std::mem::take(&mut self.stopped)
            .iter()
            .filter_map(|bundle| bundle.after_save(session).ok())
            .collect();
        self.stamp = None;
        self
    }

    pub(super) fn project_script(&self, index: usize) -> bool {
        self.watches
            .iter()
            .any(|watch| watch.bundle().project_index() == Some(index))
    }

    /// Stop the scripts that call a tool whose grant ended.
    pub(super) fn end_tool_grants(&mut self, current: &[Arc<CallableTool>]) {
        self.retain(|watch| watch.inspection.retains_tool_grants(current));
    }

    /// Stop the scripts whose shared samples end.
    pub(super) fn end_samples(&mut self, ended: impl Fn(&SamplePublication) -> bool) {
        self.retain(|watch| !watch.samples.as_deref().is_some_and(&ended));
    }

    pub(super) fn share_samples(
        &mut self,
        bundle: &BundleScript,
        samples: Option<&Arc<SamplePublication>>,
    ) {
        let Some(samples) = samples else {
            return self.retain(|watch| watch.bundle() != bundle || watch.samples.is_none());
        };
        if let Some(watch) = self
            .watches
            .iter_mut()
            .find(|watch| watch.bundle() == bundle)
        {
            watch.samples = Some(samples.clone());
        }
    }

    fn update_controls(&mut self, session: &ProjectSession) {
        let Some(preview) = self.overlay.document(session) else {
            self.mix.clear();
            self.graph = ListenerGraph::default();
            return;
        };
        self.mix = mix_changes(session, preview);
        self.graph = ListenerGraph::changes(session, preview, self.overlay.tempo(session));
    }

    fn observe(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
        playback: Option<ListenerPlayback<'_>>,
    ) {
        if self
            .watches
            .iter()
            .any(|watch| !watch.status.iter().all(ListenerStatus::disabled))
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        let cv = playback.as_ref().and_then(|playback| playback.cv);
        let scene = playback.and_then(|playback| playback.scene);
        self.update_stream(cv);
        let Some(mut clock) = self.playback.take() else {
            return;
        };
        if std::mem::take(&mut self.paused) {
            // Playback that began for the take is no start of its own.
            clock.playing |= transport.playing;
        }
        if clock.playing != transport.playing {
            self.queue.push_back(if transport.playing {
                Queued::Started
            } else {
                Queued::Stopped
            });
        }
        clock.tick(
            transport.playing,
            transport.position_beats,
            scene,
            |event, payload| self.publish(ctx, event, payload),
        );
        self.playback = Some(clock);
        self.observe_values(
            session,
            ctx,
            transport.playing.then_some(transport.position_beats),
            cv,
        );
    }

    /// Queue the event for every listener that wants it, in the order in which scripts started.
    /// A listener that still waits takes the newest event and keeps its place.
    fn publish(&mut self, ctx: &Context, event: &str, payload: Value) {
        if self.paused {
            return;
        }
        for watch in &self.watches {
            for (slot, spec) in watch.listener.listeners().iter().enumerate() {
                if watch.wants(slot, event) && spec.matches(event, payload.as_object().unwrap()) {
                    Self::enqueue(&mut self.queue, watch.id, slot, payload.clone(), None);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn enqueue(
        queue: &mut VecDeque<Queued>,
        watch: u64,
        slot: usize,
        payload: Value,
        value_key: Option<values::Key>,
    ) {
        let waiting = queue.iter_mut().find_map(|item| match item {
            Queued::Handler(call) if call.watch == watch && call.slot == slot => Some(call),
            _ => None,
        });
        if let Some(call) = waiting {
            call.payload = payload;
            call.value_key = value_key;
        } else {
            queue.push_back(Queued::Handler(Invocation {
                watch,
                slot,
                payload,
                value_key,
            }));
        }
    }

    fn wants(&self, event: &str) -> bool {
        self.watches
            .iter()
            .any(|watch| (0..watch.status.len()).any(|slot| watch.wants(slot, event)))
    }

    fn update_stream(&mut self, cv: Option<CvReadback<'_>>) {
        let next = cv.map(|readback| Arc::downgrade(readback.stream()));
        if let Some(previous) = self.cv_stream.take()
            && next.as_ref().is_none_or(|stream| !stream.ptr_eq(&previous))
        {
            for watch in &mut self.watches {
                let id = watch.id;
                watch.values.reset_modulation(|key, slots| {
                    self.queue.retain(|item| {
                        !matches!(item, Queued::Handler(call)
                            if call.watch == id && call.value_key == Some(key))
                    });
                    if let Some(run) = &mut self.run {
                        run.discarded |= run.watch == id && slots.contains(&run.slot);
                    }
                });
            }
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
        for watch in &mut self.watches {
            let (id, listeners, status) = (watch.id, watch.listener.listeners(), &watch.status);
            let (queue, run) = (&mut self.queue, &mut self.run);
            watch.values.observe(session, beat, cv, |key, value| {
                let Some(value) = value else {
                    queue.retain(|item| {
                        !matches!(item, Queued::Handler(call)
                            if call.watch == id && call.value_key == Some(key))
                    });
                    if let Some(run) = run {
                        run.discarded |= run.watch == id && run.value_key == Some(key);
                    }
                    return;
                };
                let payload = key.payload(value);
                for (slot, spec) in listeners.iter().enumerate() {
                    if !status[slot].disabled()
                        && spec.matches(key.event(), payload.as_object().unwrap())
                    {
                        Self::enqueue(queue, id, slot, payload.clone(), Some(key));
                        ctx.request_repaint();
                    }
                }
            });
        }
    }

    /// Recording follows the saved clock. Give back what the listeners changed and let them wait.
    fn pause(&mut self, session: &ProjectSession) {
        self.paused = true;
        self.queue.clear();
        if let Some(run) = &mut self.run {
            run.discarded = true;
        }
        self.overlay.clear();
        self.update_controls(session);
    }
}

impl EventWatch {
    pub(super) fn show(
        &self,
        ui: &mut Ui,
        listening: &Listening,
        session: &ProjectSession,
    ) -> Option<Intent> {
        let stop = ui
            .horizontal_wrapped(|ui| {
                let stop = ui
                    .add(theme::quiet_button(loc("Stop event watch")))
                    .clicked();
                if listening
                    .run
                    .as_ref()
                    .is_some_and(|run| run.watch == self.id)
                {
                    ui.spinner();
                }
                stop
            })
            .inner;
        show_listeners(
            ui,
            self.listener.listeners(),
            Some(&|slot| listening.state(self, slot)),
        );
        listening.show_result(ui, self, session);
        listening.show_preview(ui, session);
        stop.then_some(Intent::StopWatch)
    }
}

impl Listening {
    fn state(&self, watch: &EventWatch, slot: usize) -> (&'static str, ListenerStatus) {
        let status = watch.status[slot].clone();
        let state = if status.disabled() {
            loc("Disabled")
        } else if self
            .run
            .as_ref()
            .is_some_and(|run| run.watch == watch.id && run.slot == slot)
        {
            loc("Running")
        } else if self.queue.iter().any(|item| {
            matches!(item, Queued::Handler(call) if call.watch == watch.id && call.slot == slot)
        }) {
            loc("Queued")
        } else {
            loc("Listening")
        };
        (state, status)
    }

    fn show_result(&self, ui: &mut Ui, watch: &EventWatch, session: &ProjectSession) {
        let Some((_, result)) = self.last.as_ref().filter(|(id, _)| *id == watch.id) else {
            return;
        };
        match result {
            Err(error) => {
                ui.colored_label(theme::DANGER, display_source(error));
            }
            Ok(completion) => {
                let text = if matches!(completion.effect, CompletionEffect::ProjectEdit) {
                    loc("Listener changes kept without an Undo step.")
                } else if self.overlay.document(session).is_some() {
                    loc("Temporary preview updated.")
                } else {
                    loc("Script completed without edits.")
                };
                ui.colored_label(theme::GREEN, text);
            }
        }
    }

    fn show_preview(&self, ui: &mut Ui, session: &ProjectSession) {
        let Some(preview) = self.overlay.document(session) else {
            return;
        };
        ui.label(loc("Temporary project preview"));
        ui.label(loc("Temporary changes clear when playback or the event watch stops. Starting playback keeps those made while it was stopped."));
        let text = Translation::shared(ui.ctx());
        let before = session.document().manifest();
        let after = preview.manifest();
        let transport = &after["transport"];
        if let Some(bpm) = self.overlay.tempo(session) {
            ui.label(text.format("Preview tempo {0} BPM", &[&bpm.to_string()]));
        }
        if ["loopOn", "loopStart", "loopEnd"]
            .iter()
            .any(|&key| transport[key] != before["transport"][key])
        {
            if transport["loopOn"] == true {
                let [start, end] = ["loopStart", "loopEnd"].map(|key| transport[key].to_string());
                ui.label(text.format("Preview loop {0} – {1} beats", &[&start, &end]));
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
                    let [track, send] = [index, bus].map(|index| (index + 1).to_string());
                    let level = format!("{value:.2}");
                    ui.label(text.format("Track {0} · Send {1} · {2}", &[&track, &send, &level]));
                }
            }
        }
    }
}

type ListenerState<'a> = &'a dyn Fn(usize) -> (&'static str, ListenerStatus);

pub(super) fn show_declared(ui: &mut Ui, specs: &[ListenerSpec]) {
    show_listeners(ui, specs, None);
}

fn show_listeners(ui: &mut Ui, specs: &[ListenerSpec], state: Option<ListenerState<'_>>) {
    let text = Translation::shared(ui.ctx());
    ui.label(theme::strong(loc("Listens to"), 14.0));
    for (index, spec) in specs.iter().enumerate() {
        ui.add_space(4.0);
        let (label, status) = state.map_or_else(
            || (loc("Off"), ListenerStatus::default()),
            |state| state(index),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::strong(&spec.event, 13.0));
            ui.label(theme::secondary(label));
        });
        let condition = if spec.filter.is_empty() {
            loc("Any").to_owned()
        } else {
            spec.filter
                .iter()
                .map(|(key, value)| format!("{key} = {}", display_source(&value.to_string())))
                .collect::<Vec<_>>()
                .join(", ")
        };
        ui.label(text.format("Condition: {0}", &[&condition]));
        ui.label(match spec.on_stop {
            StopMode::Restore => loc("On stop: Restore"),
            StopMode::Keep => loc("On stop: Keep"),
        });
        if status.failures > 0 {
            // ToolInspector.cs:135
            ui.colored_label(
                theme::role(if status.disabled() {
                    "Danger"
                } else {
                    "Warning"
                }),
                text.format(
                    "Consecutive failures: {0} / {1}",
                    &[&status.failures.to_string(), &FAILURE_LIMIT.to_string()],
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
    let master = |document: &ProjectDocument| {
        let volume = &document.manifest()["transport"]["masterVolume"];
        volume.as_f64().unwrap_or(1.)
    };
    if master(preview) != master(session.document()) {
        changes.push((Fader::MasterVolume, master(preview)));
    }
    changes
}

impl ScriptPanel {
    pub(crate) fn manual_controls(
        &mut self,
        session: &ProjectSession,
        commands: &[ndms_session::Command],
    ) {
        let listening = &mut self.listening;
        if listening.overlay.release_manual_controls(session, commands) {
            listening.update_controls(session);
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
        let preview = self.listening.overlay.document(&workspace.session);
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
        if !self.listening.wants(event) {
            return;
        }
        let track = track
            .and_then(|id| i64::try_from(u64::from(id)).ok())
            .unwrap_or(-1);
        let channel = channel + 1;
        let payload = if note {
            json!({"track":track,"channel":channel,"pitch":number,"velocity":value,"on":value>0})
        } else {
            json!({"track":track,"channel":channel,"cc":number,"value":value})
        };
        self.listening.publish(ctx, event, payload);
    }

    pub(crate) fn launched(&mut self, ctx: &Context, action: crate::studio::StudioPlayback) {
        use crate::studio::StudioPlayback;
        match action {
            StudioPlayback::LaunchScene(scene) => {
                self.listening
                    .publish(ctx, "sceneLaunch", json!({"scene":scene}))
            }
            StudioPlayback::LaunchSlot { track, scene }
            | StudioPlayback::LaunchSlotWithVelocity { track, scene, .. } => self
                .listening
                .publish(ctx, "clipLaunch", json!({"track":track,"scene":scene})),
            _ => (),
        }
    }

    pub(crate) fn selection_changed(&mut self, ctx: &Context, workspace: &crate::Workspace) {
        if !self.listening.wants("selection") {
            self.listening.selection = None;
            return;
        }
        let next = workspace
            .arrangement
            .listener_selection(&workspace.session, &workspace.song);
        if let Some(previous) = self.listening.selection.replace(next.clone())
            && previous != next
        {
            self.listening.publish(ctx, "selection", next);
        }
    }

    pub(crate) fn listener_graph(&self, session: &ProjectSession) -> Option<&ListenerGraph> {
        self.listening.overlay.document(session)?;
        Some(&self.listening.graph)
    }

    pub(crate) fn mix_previews(&self, session: &ProjectSession) -> &[(Fader, f64)] {
        if self.listening.overlay.document(session).is_some() {
            &self.listening.mix
        } else {
            &[]
        }
    }

    pub(super) fn start_event_watch(&mut self, session: &ProjectSession) -> Result<(), String> {
        if self.busy() {
            return Err("Finish the current script operation first.".into());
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
            .clone()
            .ok_or("Approve these bytes first.")?;
        let inspection = review
            .inspection
            .clone()
            .filter(|inspection| has_supported_listener(inspection))
            .ok_or("Inspect an approved script with supported listeners first.")?;
        let (bundle, samples) = (review.bundle.clone(), review.share_samples.clone());
        if self.listening.find(&bundle).is_some() {
            return Err("This script is already listening.".into());
        }
        self.listen(session, host, &bundle, &inspection, samples)
    }

    fn listen(
        &mut self,
        session: &ProjectSession,
        host: ScriptHost,
        bundle: &BundleScript,
        inspection: &Arc<ScriptInspection>,
        samples: Option<Arc<SamplePublication>>,
    ) -> Result<(), String> {
        if self.listening.watches.len() >= MAX_LISTENING {
            return Err(
                "Up to 32 scripts can listen at once. Stop one before you start another.".into(),
            );
        }
        let listener = host
            .start_listeners(session, bundle, inspection)
            .map_err(|error| error.to_string())?;
        self.listening.stopped.retain(|item| item != bundle);
        self.listening.watches.push(EventWatch {
            id: NEXT_WATCH.fetch_add(1, Ordering::Relaxed),
            values: values::Watches::new(session, listener.listeners()),
            status: vec![ListenerStatus::default(); listener.listeners().len()],
            listener,
            host,
            inspection: inspection.clone(),
            samples,
        });
        let result = self.listening.follow(session);
        if result.is_err() {
            let last = self.listening.watches.last().expect("new watch").id;
            self.listening.retain(|watch| watch.id != last);
        }
        result
    }

    /// Listen with every script that the owner approved for this project, as Nota's
    /// ScriptingService.cs 114-131 does. An approval that ends with its review starts by hand.
    fn sync_listening(&mut self, session: &ProjectSession) {
        let next = self.project_trust.listeners().find(|(bundle, ..)| {
            self.listening.find(bundle).is_none() && !self.listening.stopped.contains(bundle)
        });
        let Some((bundle, host, inspection)) = next else {
            return;
        };
        let (bundle, host, inspection) = (bundle.clone(), host.clone(), inspection.clone());
        if let Err(error) = self.listen(session, host, &bundle, &inspection, None) {
            self.feedback = Some(Err(error));
            self.listening.stopped.push(bundle);
        }
    }

    /// Stop the script under review and keep it off until the owner starts it again.
    pub(super) fn stop_reviewed_watch(&mut self) {
        if let Some(bundle) = self.review.as_ref().map(|review| review.bundle.clone()) {
            self.stop_listening(&bundle);
        }
    }

    pub(super) fn stop_listening(&mut self, bundle: &BundleScript) {
        if self.listening.find(bundle).is_some() {
            self.listening.stopped.push(bundle.clone());
            self.listening.retain(|watch| watch.bundle() != bundle);
        }
    }

    /// Whether the reviewed script listens on an approval that ends with its review.
    pub(super) fn review_holds_a_watch(&self) -> bool {
        self.review.as_ref().is_some_and(|review| {
            self.listening.find(&review.bundle).is_some()
                && self.project_trust.approval(&review.bundle).is_none()
        })
    }

    /// End every watch whose approval lasted only as long as the review.
    pub(super) fn end_reviewed_watches(&mut self) {
        let trust = &self.project_trust;
        self.listening
            .retain(|watch| trust.approval(watch.bundle()).is_some());
    }

    #[cfg(test)]
    pub(super) fn stop_event_watch(&mut self) {
        self.listening.retain(|_| false);
    }

    pub(crate) fn hold_listener_edits(&mut self, hold: bool) {
        self.listening.hold_edits = hold;
    }

    pub(crate) fn pause_listeners(&mut self, session: &ProjectSession) {
        self.listening.pause(session);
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
        let before = session.stamp();
        self.poll_run(session, ctx, transport, devices);
        self.poll_waiting_tools(session, ctx, transport, server);
        let edited = before != session.stamp();
        let change = self.poll_listeners(session, ctx, transport, playback);
        if edited { GraphChange::Replace } else { change }
    }

    /// Run the handlers whose events came. This goes on while the panel is hidden or a dialog
    /// is open, since both leave Nota's listeners alone.
    pub(crate) fn poll_listeners(
        &mut self,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
        playback: Option<ListenerPlayback<'_>>,
    ) -> GraphChange {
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
        let before = clock(session);
        self.sync_listening(session);
        if self.listening.watches.is_empty() {
            return GraphChange::Routing;
        }
        if let Err(error) = self.listening.refresh(session) {
            self.feedback = Some(Err(error));
            ctx.request_repaint();
        }
        self.listening.observe(session, ctx, transport, playback);
        // A run holds one revision of the project. Its handlers wait for it, as in Nota's queue.
        while !self.busy() && self.next_handler(session, ctx, transport) {}
        if before == clock(session) {
            GraphChange::Routing
        } else {
            GraphChange::ListenerTempo
        }
    }

    /// Finish the active handler or start the next one. Returns whether to go on at once.
    fn next_handler(
        &mut self,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
    ) -> bool {
        if let Some(run) = &mut self.listening.run {
            if run.done.is_none() {
                run.done = match run.pending.result.try_recv() {
                    Ok(result) => Some(result.map(|(staged, _)| staged)),
                    Err(mpsc::TryRecvError::Empty) => return false,
                    Err(mpsc::TryRecvError::Disconnected) => Some(Err(ScriptError::Host(
                        std::io::Error::other("The script worker stopped unexpectedly."),
                    ))),
                };
            }
            if run.discarded {
                self.listening.run = None;
                return true;
            }
            if self.listening.hold_edits
                && matches!(&run.done, Some(Ok(staged)) if staged.keeps_edits())
            {
                return false;
            }
            let run = self.listening.run.take().expect("active handler");
            let result = run.done.expect("finished handler");
            self.finish_handler(session, run.watch, run.slot, result);
            ctx.request_repaint();
            return true;
        }
        if self.listening.hold_edits
            && matches!(self.listening.queue.front(), Some(Queued::Started))
        {
            return false;
        }
        let result = match self.listening.queue.pop_front() {
            None => return false,
            Some(Queued::Stopped) => {
                self.listening.overlay.clear();
                self.listening.update_controls(session);
                Ok(())
            }
            Some(Queued::Started) => {
                let kept = self.listening.overlay.settle(session);
                kept.map_err(|error| error.to_string())
                    .and_then(|()| self.listening.refresh(session))
            }
            Some(Queued::Handler(call)) => self.run_handler(session, ctx, call, transport),
        };
        if let Err(error) = result {
            self.feedback = Some(Err(error));
            ctx.request_repaint();
        }
        true
    }

    fn run_handler(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        call: Invocation,
        transport: ScriptTransport,
    ) -> Result<(), String> {
        let listening = &mut self.listening;
        let Some(watch) = listening.watches.iter().find(|item| item.id == call.watch) else {
            return Ok(());
        };
        let run = watch
            .listener
            .prepare_shared_listener(
                &listening.overlay,
                &watch.host,
                session,
                call.slot,
                call.payload,
                Some(transport),
            )
            .and_then(|run| {
                run.map(|run| {
                    let run = super::with_runtime(run, self.session_runtime.as_ref(), session)?;
                    samples::attach(run, watch.samples.as_ref())
                })
                .transpose()
            });
        let run = match run {
            Ok(Some(run)) => Pending::spawn(
                session,
                ctx,
                watch.host.clone(),
                run,
                watch.listener.cancellation().clone(),
                Purpose::Event,
                super::RunInputs::default(),
            ),
            Ok(None) => return Ok(()),
            Err(error) => Err(error.to_string()),
        };
        match run {
            Ok(pending) => {
                listening.run = Some(HandlerRun {
                    watch: call.watch,
                    slot: call.slot,
                    value_key: call.value_key,
                    pending,
                    done: None,
                    discarded: false,
                });
                ctx.request_repaint();
                Ok(())
            }
            Err(error) => {
                listening.retain(|watch| watch.id != call.watch);
                Err(error)
            }
        }
    }

    fn finish_handler(
        &mut self,
        session: &mut ProjectSession,
        id: u64,
        slot: usize,
        result: Result<StagedRun, ScriptError>,
    ) {
        let listening = &mut self.listening;
        let Some(watch) = listening.watches.iter_mut().find(|watch| watch.id == id) else {
            return;
        };
        let before = session.stamp();
        let tempo = session.document().manifest()["transport"]["bpm"].as_f64();
        let result = result.and_then(|staged| {
            watch
                .listener
                .apply_shared_event(&mut listening.overlay, &watch.host, session, staged)
        });
        let name = display_source(watch.bundle().name());
        match result {
            Ok(outcome) => {
                watch.status[slot] = ListenerStatus::default();
                let next = session.document().manifest()["transport"]["bpm"].as_f64();
                if watch.listener.listeners()[slot].event == "tempo"
                    && tempo != next
                    && let Some(clock) = &mut listening.playback
                {
                    // A Keep handler's own tempo write is already accounted for.
                    clock.bpm = next;
                }
                self.console.event(&name, (&outcome).into(), None);
                let edited = session.stamp() != before;
                listening.last = Some((id, Ok(Completion::run(outcome, edited))));
                if let Err(error) = listening.refresh(session) {
                    self.feedback = Some(Err(error));
                }
                // Temporary edits leave the revision alone, so refreshing does not see them.
                listening.update_controls(session);
            }
            Err(error) => {
                let ended = watch.listener.verify(session).is_err()
                    || !matches!(
                        error,
                        ScriptError::Rejected(_) | ScriptError::Timeout | ScriptError::Session(_)
                    );
                let error = error.to_string();
                self.console.event(&name, Default::default(), Some(&error));
                if ended {
                    self.feedback = Some(Err(error));
                    listening.retain(|watch| watch.id != id);
                    listening.update_controls(session);
                    return;
                }
                let status = &mut watch.status[slot];
                status.failures += 1;
                let end = error.floor_char_boundary(error.len().min(OUTPUT_LIMIT));
                status.last_error = display_source(&error[..end]);
                if status.disabled() {
                    watch.values.disable(slot);
                    listening.queue.retain(|item| {
                        !matches!(item, Queued::Handler(call)
                            if call.watch == id && call.slot == slot)
                    });
                }
                listening.last = Some((id, Err(error)));
            }
        }
    }

    /// Scripts that listen besides the one under review.
    pub(super) fn show_listening(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
    ) -> Option<BundleScript> {
        let reviewed = self.review.as_ref().map(|review| &review.bundle);
        let mut others = self
            .listening
            .watches
            .iter()
            .filter(|watch| Some(watch.bundle()) != reviewed)
            .peekable();
        others.peek()?;
        let mut stop = None;
        let text = Translation::shared(ui.ctx());
        ui.label(theme::secondary(loc(
            "Listening while this project is open",
        )));
        for watch in others {
            let name = display_source(watch.bundle().name());
            ui.push_id(("listening", watch.id), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(&name);
                    let button = ui.add(theme::quiet_button(loc("Stop")));
                    button.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            text.format("Stop listening with {0}", &[&name]),
                        )
                    });
                    if button.clicked() {
                        stop = Some(watch.bundle().clone());
                    }
                });
                for status in watch.status.iter().filter(|status| status.failures > 0) {
                    ui.colored_label(theme::WARNING, &status.last_error);
                }
            });
        }
        if reviewed.is_none_or(|bundle| self.listening.find(bundle).is_none()) {
            self.listening.show_preview(ui, session);
        }
        stop
    }
}

#[cfg(test)]
impl ScriptPanel {
    pub(super) fn handlers_busy(&self) -> bool {
        self.listening.run.is_some() || !self.listening.queue.is_empty() || self.busy()
    }

    pub(super) fn listener_preview(&self, session: &ProjectSession) -> Option<&ProjectDocument> {
        self.listening.overlay.document(session)
    }

    pub(super) fn listens(&self) -> bool {
        !self.listening.watches.is_empty()
    }

    /// The result of the last handler, or of the panel when no handler reported one.
    pub(super) fn event_feedback(&self) -> Option<&Result<Completion, String>> {
        let last = self.listening.last.as_ref().map(|(_, result)| result);
        last.or(self.feedback.as_ref())
    }

    pub(super) fn take_event_feedback(&mut self) -> Option<Result<Completion, String>> {
        let last = self.listening.last.take().map(|(_, result)| result);
        last.or_else(|| self.feedback.take())
    }

    pub(super) fn listener_cancellation(&self) -> Cancellation {
        self.listening.watches[0].listener.cancellation().clone()
    }
}

#[cfg(test)]
mod clock_tests;
