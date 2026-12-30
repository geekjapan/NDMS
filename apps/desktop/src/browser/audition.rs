// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering::Relaxed},
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::Duration;

use eframe::egui::{self, Context, Ui};
use ndms_io::SamplePreview;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::preset::{PresetPatch, PresetTarget};
use ndms_session::{
    AutomationPoint, AutomationTarget, Command, DeviceKind, PreparedFactoryMosaicPreset,
    PreparedSampleTarget, ProjectSession, RhythmEdit, SampleInstrumentKind, TrackId, TrackKind,
    factory_mosaic_presets,
};
use serde_json::json;

use super::mosaic_packs::PackPreset;
use super::sample_player::{self, Sample};
use crate::{playback::Playback, settings::Translation, theme, workspace_ui::project_focus};

mod demo;
mod input;
pub(super) mod rows;

use input::{Input, Phrase};

pub(super) use demo::{Demo, SampleInput};

pub(crate) const DEFAULT_RHYTHM_KIT: &str = "kompakt";

#[derive(Clone, PartialEq)]
pub(super) struct DevicePreview {
    pub(super) name: String,
    subject: Subject,
}

/// The sound that a Mosaic preview plays.
#[derive(Clone)]
enum Multisample {
    Factory(&'static str),
    Pack(Arc<PackPreset>),
}

impl PartialEq for Multisample {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Factory(a), Self::Factory(b)) => a == b,
            (Self::Pack(a), Self::Pack(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[derive(Clone, PartialEq)]
enum Subject {
    Notes(PresetPatch, Input, Option<Multisample>),
    Effect(PresetPatch),
    Kit { id: String, rhythm: bool },
}

#[derive(Clone, PartialEq)]
pub(super) struct Plan {
    pub(super) preview: DevicePreview,
    pub(super) demo: Demo,
    pub(super) sample: Option<SampleInput>,
}

impl Plan {
    pub(super) fn new(preview: DevicePreview, demo: Demo, sample: Option<SampleInput>) -> Self {
        let demo = if demo == Demo::Sample && sample.is_none() {
            Demo::Auto
        } else {
            demo
        };
        let demo = preview
            .effect_kind()
            .map_or(Demo::Auto, |kind| demo.resolve(kind));
        Self {
            preview,
            demo,
            sample: if demo == Demo::Sample { sample } else { None },
        }
    }

    pub(super) fn show_info(&self, ui: &mut Ui, audition: Option<&Audition>) {
        let tr = &Translation::shared(ui.ctx());
        let title = self.preview.title();
        ui.add(egui::Label::new(theme::strong(&title, 13.0)).truncate())
            .on_hover_text(title);
        let mut detail = match &self.preview.subject {
            Subject::Notes(_, input, _) => tr.text(input.label()).to_owned(),
            Subject::Kit { id, .. } => {
                let groove = tr.text(Input::Groove.label());
                match kit_by_id(id) {
                    Some(kit) if kit.name != self.preview.name => {
                        format!("{groove} · {}", kit.name)
                    }
                    _ => groove.to_owned(),
                }
            }
            Subject::Effect(_) => self
                .sample
                .as_ref()
                .map_or_else(|| tr.text(self.demo.label()).to_owned(), SampleInput::name),
        };
        if let Some(State::Ready(pcm) | State::Playing(pcm, _)) = audition.map(|task| &task.state) {
            let hundredths = pcm.samples.len() as u64 * 100 / u64::from(pcm.rate);
            detail.push_str(&format!(
                " · {}.{:02} s",
                hundredths / 100,
                hundredths % 100
            ));
        }
        ui.add(egui::Label::new(theme::secondary(&detail)).truncate())
            .on_hover_text(detail);
    }

    pub(super) fn render(self, cancelled: &AtomicBool) -> Result<Audio, String> {
        if cancelled.load(Relaxed) {
            return Err("Audition cancelled.".into());
        }
        match self.preview.subject {
            Subject::Effect(patch) => {
                let input = self.demo.render(self.sample, cancelled)?;
                render_audio_effect(patch, input, cancelled)
            }
            Subject::Notes(patch, input, mosaic) => {
                render_phrase(patch, input.phrase(), mosaic.as_ref(), cancelled)
            }
            Subject::Kit { id, rhythm } => render(kit_excerpt(&id, rhythm, cancelled)?, cancelled),
        }
    }
}

impl DevicePreview {
    pub(super) const BUTTON_WIDTH: f32 = 40.0;

    pub(super) fn supports(kind: DeviceKind, builtin_kind: i32) -> bool {
        match kind {
            DeviceKind::Instrument if builtin_kind == 4 => true,
            DeviceKind::Instrument | DeviceKind::Midi => {
                crate::devices_editor::registered_slug(kind, builtin_kind).is_some()
            }
            DeviceKind::Audio => {
                u32::try_from(builtin_kind).is_ok_and(ndms_effects::builtin_is_supported)
            }
        }
    }

    pub(super) fn builtin(name: &str, kind: DeviceKind, builtin_kind: i32) -> Option<Self> {
        if !Self::supports(kind, builtin_kind) {
            return None;
        }
        if kind == DeviceKind::Instrument && matches!(builtin_kind, 4 | 12) {
            return Some(Self::kit(name, DEFAULT_RHYTHM_KIT, builtin_kind == 12));
        }
        let defaults = kind.builtin_parameter_defaults(builtin_kind)?;
        let patch = PresetPatch::from_values(kind, builtin_kind, &defaults)?;
        Some(Self::preset(name, patch))
    }

    fn preset(name: &str, patch: PresetPatch) -> Self {
        Self::from_patch(name, "", patch)
    }

    fn factory(preset: &'static ndms_session::preset::FactoryPreset, patch: PresetPatch) -> Self {
        let mut preview = Self::from_patch(preset.name(), &preset.category, patch);
        if preset.kind == DeviceKind::Instrument
            && preset.builtin_kind == 17
            && preset.name() != "Init"
            && let Subject::Notes(_, _, source) = &mut preview.subject
        {
            *source = Some(Multisample::Factory(preset.name()));
        }
        preview
    }

    fn pack(preset: &Arc<PackPreset>) -> Self {
        let mut preview = Self::preset(&preset.name, preset.patch.clone());
        if let Subject::Notes(_, _, source) = &mut preview.subject {
            *source = Some(Multisample::Pack(preset.clone()));
        }
        preview
    }

    fn from_patch(name: &str, category: &str, patch: PresetPatch) -> Self {
        let subject = if patch.kind == DeviceKind::Audio {
            Subject::Effect(patch)
        } else {
            let input = Input::select(&patch, category, name);
            Subject::Notes(patch, input, None)
        };
        Self {
            name: name.into(),
            subject,
        }
    }

    pub(super) fn kit(name: &str, id: &str, rhythm: bool) -> Self {
        Self {
            name: name.into(),
            subject: Subject::Kit {
                id: id.into(),
                rhythm,
            },
        }
    }

    pub(super) fn title(&self) -> String {
        use std::sync::LazyLock;
        static NAMES: LazyLock<Vec<(DeviceKind, i32, String)>> = LazyLock::new(|| {
            [DeviceKind::Instrument, DeviceKind::Midi, DeviceKind::Audio]
                .into_iter()
                .flat_map(|stage| {
                    super::devices::palette_builtins(stage)
                        .map(move |(id, name, _, _)| (stage, id, name))
                })
                .collect()
        });
        let device = match &self.subject {
            Subject::Kit { rhythm: true, .. } => "Rhythm",
            Subject::Kit { rhythm: false, .. } => "Drum Rack",
            Subject::Notes(patch, ..) | Subject::Effect(patch) => {
                match (patch.kind, patch.builtin_kind) {
                    (DeviceKind::Instrument, 0) => "Synth",
                    (DeviceKind::Instrument, 7) => "Bass",
                    (kind, builtin) => NAMES
                        .iter()
                        .find(|(stage, id, _)| (*stage, *id) == (kind, builtin))
                        .map_or("", |(_, _, name)| name.as_str()),
                }
            }
        };
        if device.is_empty() || device == self.name {
            self.name.clone()
        } else {
            format!("{device} · {}", self.name)
        }
    }

    pub(super) fn effect_kind(&self) -> Option<i32> {
        match &self.subject {
            Subject::Effect(patch) => Some(patch.builtin_kind),
            _ => None,
        }
    }

    pub(super) fn button(ui: &mut Ui, name: &str, enabled: bool) -> bool {
        let tr = &Translation::shared(ui.ctx());
        let label = tr.format("Preview {0}", &[name]);
        let response = ui
            .add_enabled(
                enabled,
                egui::Button::new(theme::secondary(tr.text("Play")))
                    .min_size(egui::vec2(Self::BUTTON_WIDTH, 20.0)),
            )
            .on_hover_text(&label)
            .on_disabled_hover_text(
                tr.text("Preview is unavailable during the current operation."),
            );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label.as_str())
        });
        project_focus(ui, response).clicked()
    }
}

/// A song to hear and when to stop hearing it, in frames.
struct Excerpt {
    document: ProjectDocument,
    phrase: u64,
    /// The longest the sound may ring once the phrase is over.
    tail: u64,
    /// Whether instruments hear a running transport.
    rolling: bool,
}

pub(super) struct Audition {
    pub(super) generation: u64,
    pub(super) plan: Plan,
    state: State,
    pub(super) start_fraction: f64,
}

enum State {
    Preparing(Preparation),
    Ready(Pcm),
    Playing(Pcm, SamplePreview),
}

type Pcm = Arc<Sample>;

struct Preparation {
    receiver: Receiver<Result<Pcm, String>>,
    cancelled: Arc<AtomicBool>,
}

impl Preparation {
    fn poll(&self) -> Result<Option<Pcm>, String> {
        match self.receiver.try_recv() {
            Ok(prepared) => prepared.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("Audition worker stopped.".into()),
        }
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        self.cancelled.store(true, Relaxed);
    }
}

struct Work {
    ctx: Context,
    plan: Plan,
    cancelled: Arc<AtomicBool>,
    sender: mpsc::Sender<Result<Pcm, String>>,
}

#[derive(Default)]
enum Pending {
    #[default]
    Idle,
    Render(Box<Work>),
    Closed,
}

pub(super) struct Worker {
    queue: Arc<(Mutex<Pending>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    pub(super) fn new() -> Result<Self, String> {
        let shared = Arc::new((Mutex::new(Pending::Idle), Condvar::new()));
        let task = shared.clone();
        let thread = std::thread::Builder::new()
            .name("ndms-audition".into())
            .spawn(move || {
                let (queue, wake) = &*task;
                loop {
                    let work = {
                        let queue = wake
                            .wait_while(queue.lock().expect("audition queue"), |state| {
                                matches!(state, Pending::Idle)
                            })
                            .expect("audition queue");
                        let mut queue = queue;
                        match std::mem::replace(&mut *queue, Pending::Idle) {
                            Pending::Render(work) => work,
                            Pending::Closed => return,
                            Pending::Idle => unreachable!(),
                        }
                    };
                    let result = work
                        .plan
                        .render(&work.cancelled)
                        .and_then(|audio| Sample::from_audio(audio, 2, None, None))
                        .map(Arc::new);
                    if !work.cancelled.load(Relaxed) && work.sender.send(result).is_ok() {
                        work.ctx.request_repaint();
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            queue: shared,
            thread: Some(thread),
        })
    }

    fn start(&self, ctx: &Context, plan: Plan) -> Preparation {
        let (sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (queue, wake) = &*self.queue;
        *queue.lock().expect("audition queue") = Pending::Render(Box::new(Work {
            ctx: ctx.clone(),
            plan,
            cancelled: cancelled.clone(),
            sender,
        }));
        wake.notify_one();
        Preparation {
            receiver,
            cancelled,
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let (queue, wake) = &*self.queue;
        *queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Pending::Closed;
        wake.notify_one();
    }
}

impl Audition {
    pub(super) fn prepare(worker: &Worker, ctx: &Context, plan: Plan, generation: u64) -> Self {
        Self {
            generation,
            state: State::Preparing(worker.start(ctx, plan.clone())),
            start_fraction: 0.0,
            plan,
        }
    }

    pub(super) fn ready(&mut self) -> Result<bool, String> {
        if let State::Preparing(preparation) = &self.state {
            let Some(pcm) = preparation.poll()? else {
                return Ok(false);
            };
            self.state = State::Ready(pcm);
        }
        Ok(true)
    }

    pub(super) fn replay(&self) -> Option<Self> {
        let pcm = match &self.state {
            State::Ready(pcm) | State::Playing(pcm, _) => pcm.clone(),
            State::Preparing(_) => return None,
        };
        Some(Self {
            generation: self.generation,
            plan: self.plan.clone(),
            state: State::Ready(pcm),
            start_fraction: 0.0,
        })
    }

    pub(super) fn pump(
        &mut self,
        ctx: &Context,
        playback: &mut Playback,
        preferences: &sample_player::Preferences,
    ) -> Result<bool, String> {
        if !self.ready()? {
            return Ok(true);
        }
        match &self.state {
            State::Ready(pcm) => {
                if !playback.browser_preview_output_available() {
                    return Err(
                        "Connect an audio output to hear device and preset previews.".into(),
                    );
                }
                self.state = State::Playing(
                    pcm.clone(),
                    pcm.start(playback, self.start_fraction, preferences)?,
                );
            }
            State::Playing(_, voice) => {
                if !playback.browser_preview_output_available() {
                    return Err("The audio output disconnected.".into());
                }
                if voice.position_seconds().is_none() {
                    return Ok(false);
                }
            }
            State::Preparing(_) => unreachable!(),
        }
        ctx.request_repaint_after(Duration::from_millis(30));
        Ok(true)
    }

    pub(super) fn voice(&self) -> Option<&SamplePreview> {
        match &self.state {
            State::Playing(_, voice) => Some(voice),
            _ => None,
        }
    }

    pub(super) fn graph(&self, ui: &mut Ui, spectrum: bool) -> Option<f64> {
        let (pcm, position) = match &self.state {
            State::Preparing(_) => return None,
            State::Ready(pcm) => (pcm, None),
            State::Playing(pcm, voice) => (pcm, voice.position_seconds()),
        };
        let fraction = sample_player::waveform(ui, pcm, position, spectrum, self.voice())?;
        if let Some(voice) = self.voice()
            && voice.seek((pcm.samples.len() as f64 * fraction) as u64)
        {
            return None;
        }
        Some(fraction)
    }

    /// Block until the worker has rendered the sound or failed.
    #[cfg(test)]
    pub(super) fn wait_until_prepared(&mut self) {
        if let State::Preparing(preparation) = &mut self.state {
            crate::record::stepped::wait_for_result(&mut preparation.receiver);
        }
    }

    #[cfg(test)]
    pub(super) fn render_prepared(&mut self) -> Result<Option<Audio>, String> {
        if !self.ready()? {
            return Ok(None);
        }
        let State::Ready(pcm) = &self.state else {
            panic!("expected prepared PCM");
        };
        Ok(Some(Audio {
            frames: pcm.samples.as_ref().clone(),
            sample_rate: pcm.rate,
        }))
    }
}

fn render_phrase(
    patch: PresetPatch,
    phrase: Phrase,
    mosaic: Option<&Multisample>,
    cancelled: &AtomicBool,
) -> Result<Audio, String> {
    render(
        preset_notes(patch, phrase, 120.0, mosaic, cancelled)?,
        cancelled,
    )
}

const SAMPLE_RATE: u32 = 48_000;
/// Nota's rig has no mixer to clip in. Play the track this much softer and raise the result.
const HEADROOM: f32 = 16.0;
/// The fader also undoes the 3 dB a centered track loses in the pan law.
const FADER: f64 = std::f64::consts::SQRT_2 / HEADROOM as f64;

pub(super) fn render_mosaic(
    path: &std::path::Path,
    cancelled: &AtomicBool,
) -> Result<Audio, String> {
    let document =
        crate::devices_editor::MosaicFileImport::preview(path, || cancelled.load(Relaxed))?;
    let renderer =
        ndms_engine::Renderer::prepare(&document, SAMPLE_RATE).map_err(|e| e.to_string())?;
    render_pcm(renderer, SAMPLE_RATE as usize, cancelled)
}

pub(super) fn render_midi(path: &std::path::Path, cancelled: &AtomicBool) -> Result<Audio, String> {
    const MAX_MIDI_PREVIEW_FRAMES: u64 = 60 * SAMPLE_RATE as u64;
    if cancelled.load(Relaxed) {
        return Err("Audition cancelled.".into());
    }
    let document = ndms_session::read_midi_audition(path).map_err(|error| error.to_string())?;
    let document = with_midi_audition_drums(document).map_err(|error| error.to_string())?;
    let renderer = ndms_engine::Renderer::prepare(&document, SAMPLE_RATE)
        .map_err(|error| error.to_string())?;
    let frames = renderer.duration_frames().min(MAX_MIDI_PREVIEW_FRAMES) as usize;
    render_pcm(renderer, frames, cancelled)
}

fn with_midi_audition_drums(
    document: ProjectDocument,
) -> Result<ProjectDocument, ndms_session::SessionError> {
    let tracks = document.manifest()["tracks"]
        .as_array()
        .expect("SMF tracks");
    let drums: Vec<_> = tracks
        .iter()
        .enumerate()
        .filter_map(|(index, track)| {
            (track["instrument"]["kind"].as_i64() == Some(12)).then_some(index)
        })
        .collect();
    if drums.is_empty() {
        return Ok(document);
    }

    let mut session = ProjectSession::new(document);
    let clear_patterns: Vec<_> = drums
        .iter()
        .map(|&index| Command::EditRhythm {
            track: session.track_id(index).expect("SMF percussion track"),
            edit: RhythmEdit::ClearBank { bank: 0 },
        })
        .collect();
    session.apply(session.stamp(), &clear_patterns)?;

    let mut manifest = session.document().manifest().clone();
    for index in drums {
        let notes = manifest["tracks"][index]["midiClips"][0]["notes"]
            .as_array_mut()
            .expect("SMF percussion notes");
        for note in notes {
            let pitch = note["pitch"].as_u64().expect("SMF note pitch");
            // Approximate the GM cymbals and toms with the closest Rhythm pads.
            note["pitch"] = json!(match pitch {
                35 | 36 => 36,
                38 | 40 => 38,
                39 => 39,
                42 | 44 => 42,
                46 | 49 | 51..=53 | 55 | 57 | 59 => 46,
                45 | 47 | 48 | 50 => 45,
                41 | 43 => 41,
                _ => 37,
            });
        }
    }
    Ok(session.document().with_manifest(manifest)?)
}

fn render(excerpt: Excerpt, cancelled: &AtomicBool) -> Result<Audio, String> {
    let audio = render_document(excerpt, cancelled)?;
    if !audio.frames.iter().flatten().any(|&sample| sample != 0.0) {
        return Err("This device or preset produced no preview audio.".into());
    }
    Ok(audio)
}

/// Plays the phrase, then the tail until it dies away or runs out, as Nota's audition rig does
/// (io/Audition.cpp 241-390).
fn render_document(excerpt: Excerpt, cancelled: &AtomicBool) -> Result<Audio, String> {
    const BLOCK: usize = 256;
    const AUDIBLE: f32 = 1e-4;
    const QUIET: usize = SAMPLE_RATE as usize / 4;
    const AFTER_LAST_SOUND: usize = SAMPLE_RATE as usize / 20;
    const FADE: usize = SAMPLE_RATE as usize * 3 / 10;
    const CEILING: f32 = 0.977;

    if cancelled.load(Relaxed) {
        return Err("Audition cancelled.".into());
    }
    let mut renderer =
        ndms_engine::Renderer::prepare_audition(&excerpt.document, SAMPLE_RATE, excerpt.rolling)
            .map_err(|error| error.to_string())?;
    let phrase = excerpt.phrase as usize;
    let limit = phrase + excerpt.tail as usize;
    let mut frames: Vec<[f32; 2]> = Vec::with_capacity(limit);
    let (mut sounded, mut rests) = (0, false);
    while frames.len() < limit && !rests {
        if cancelled.load(Relaxed) {
            return Err("Audition cancelled.".into());
        }
        let start = frames.len();
        frames.resize(limit.min(start + BLOCK), [0.0; 2]);
        let block = &mut frames[start..];
        renderer
            .process_offline(block)
            .map_err(|error| error.to_string())?;
        let mut audible = false;
        for sample in block.iter_mut().flatten() {
            *sample = if sample.is_finite() {
                *sample * HEADROOM
            } else {
                0.0
            };
            audible |= sample.abs() > AUDIBLE;
        }
        if audible {
            sounded = frames.len();
        }
        rests = frames.len() >= phrase && frames.len() - sounded >= QUIET;
    }
    if rests {
        frames.truncate(sounded + AFTER_LAST_SOUND);
    } else {
        let fade = FADE.min(frames.len());
        for (offset, frame) in frames.iter_mut().rev().take(fade).enumerate() {
            *frame = frame.map(|sample| sample * offset as f32 / fade as f32);
        }
    }
    let peak = frames
        .iter()
        .flatten()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    if peak > CEILING {
        for sample in frames.iter_mut().flatten() {
            *sample *= CEILING / peak;
        }
    }
    Ok(Audio {
        sample_rate: SAMPLE_RATE,
        frames,
    })
}

fn render_pcm(
    mut renderer: ndms_engine::Renderer,
    frame_count: usize,
    cancelled: &AtomicBool,
) -> Result<Audio, String> {
    if cancelled.load(Relaxed) {
        return Err("Audition cancelled.".into());
    }
    let mut frames = vec![[0.0; 2]; frame_count];
    for block in frames.chunks_mut(128) {
        if cancelled.load(Relaxed) {
            return Err("Audition cancelled.".into());
        }
        renderer
            .process_offline(block)
            .map_err(|error| error.to_string())?;
    }
    if !frames.iter().flatten().all(|sample| sample.is_finite()) {
        return Err("Preview audio contains invalid samples.".into());
    }
    Ok(Audio {
        sample_rate: SAMPLE_RATE,
        frames,
    })
}

#[cfg(test)]
fn preset_excerpt(patch: PresetPatch) -> Result<Excerpt, String> {
    let input = Input::select(&patch, "", "");
    preset_notes(patch, input.phrase(), 120.0, None, &AtomicBool::new(false))
}

fn phrase_frames(beats: f64, bpm: f64) -> u64 {
    (beats * f64::from(SAMPLE_RATE) * 60.0 / bpm).ceil() as u64
}

// Control values from Nota PresetAudition.MidiHostPatch at ea4778c2.
fn midi_host_patch() -> Option<PresetPatch> {
    let controls = [
        ("wave", 0.667),
        ("attack", 0.0),
        ("decay", 0.55),
        ("sustain", 0.5),
        ("release", 0.35),
        ("cutoff", 0.7),
        ("resonance", 0.1),
        ("filenv", 0.4),
        ("velamp", 0.8),
        ("gain", 0.8),
    ];
    let named = controls
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    PresetPatch::factory(DeviceKind::Instrument, 0, &named, true)
}

fn preset_notes(
    patch: PresetPatch,
    phrase: Phrase,
    bpm: f64,
    mosaic: Option<&Multisample>,
    cancelled: &AtomicBool,
) -> Result<Excerpt, String> {
    let result = || -> Result<Excerpt, Box<dyn std::error::Error>> {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session.apply(
            session.stamp(),
            &[
                Command::SetTempo { bpm },
                Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "Preset audition".into(),
                },
            ],
        )?;
        let track = session.track_id(0).expect("audition track");
        let (builtin_kind, target) = if patch.kind == DeviceKind::Instrument {
            (
                patch.builtin_kind,
                PresetTarget::InPlace { track, index: 0 },
            )
        } else {
            (0, PresetTarget::Append(track))
        };
        session.apply(
            session.stamp(),
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Instrument,
                builtin_kind,
                index: 0,
            }],
        )?;
        if cancelled.load(Relaxed) {
            return Err("Audition cancelled.".into());
        }
        if patch.kind == DeviceKind::Midi {
            session.apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::InPlace { track, index: 0 },
                    patch: midi_host_patch().ok_or("MIDI preview sound unavailable.")?,
                    tag: None,
                }],
            )?;
        } else if patch
            .sampler()
            .is_none_or(|sampler| sampler.source.is_none())
        {
            prepare_instrument_source(&mut session, track, builtin_kind, mosaic, cancelled)?;
        }
        session.apply(
            session.stamp(),
            &[
                Command::ApplyDevicePreset {
                    target,
                    patch,
                    tag: None,
                },
                Command::SetVolume {
                    track,
                    value: FADER,
                },
                Command::CreateMidiClip {
                    track,
                    start_beat: 0.0,
                    length_beats: phrase.beats,
                },
                Command::AppendMidiNotes {
                    track,
                    index: 0,
                    notes: phrase.notes,
                },
            ],
        )?;
        Ok(Excerpt {
            document: session.document().clone(),
            phrase: phrase_frames(phrase.beats, bpm),
            tail: (phrase.tail * f64::from(SAMPLE_RATE)) as u64,
            rolling: phrase.rolling,
        })
    };
    result().map_err(|error| error.to_string())
}

fn prepare_instrument_source(
    session: &mut ProjectSession,
    track: TrackId,
    builtin_kind: i32,
    mosaic: Option<&Multisample>,
    cancelled: &AtomicBool,
) -> Result<(), Box<dyn std::error::Error>> {
    if cancelled.load(Relaxed) {
        return Err("Audition cancelled.".into());
    }
    match builtin_kind {
        1 => {
            // keysTone in io/Audition.cpp 47-68: brighter partials of a struck C4 die faster.
            let frames = (0..SAMPLE_RATE * 11 / 5)
                .map(|index| {
                    let seconds = f64::from(index) / f64::from(SAMPLE_RATE);
                    let tone: f64 = (1..=8)
                        .map(f64::from)
                        .map(|partial| {
                            let stretch = partial * (1.0 + 0.0004 * partial * partial);
                            (std::f64::consts::TAU * 261.625_565_3 * stretch * seconds).sin()
                                * (-seconds * (1.2 + 0.9 * partial)).exp()
                                / partial
                        })
                        .sum();
                    [(tone * 0.42 * (seconds / 0.004).min(1.0)) as f32; 2]
                })
                .collect();
            let audio = Audio {
                sample_rate: SAMPLE_RATE,
                frames,
            };
            let asset = PreparedAudio::stage(Arc::new(audio), 1)?;
            session.assign_prepared_sample(
                session.stamp(),
                PreparedSampleTarget::Instrument {
                    track,
                    kind: SampleInstrumentKind::Sampler,
                },
                asset,
                60,
                "Sample 1",
            )?;
        }
        17 => {
            let cancelled = || cancelled.load(Relaxed);
            let factory = |name: &str| -> Result<_, Box<dyn std::error::Error>> {
                let sound = factory_mosaic_presets()
                    .iter()
                    .find(|preset| preset.name == name)
                    .ok_or("The stock Mosaic preview source is unavailable.")?;
                Ok(PreparedFactoryMosaicPreset::prepare(sound, cancelled)?)
            };
            let preset = match mosaic {
                Some(Multisample::Pack(preset)) => preset.prepare(&cancelled)?,
                Some(Multisample::Factory(name)) => factory(name)?,
                None => factory("Felt Piano")?,
            };
            session.apply(
                session.stamp(),
                &[Command::LoadFactoryMosaicPreset {
                    track,
                    chain: None,
                    preset,
                }],
            )?;
        }
        _ => (),
    }
    Ok(())
}

fn render_audio_effect(
    patch: PresetPatch,
    input: impl Into<Arc<Audio>>,
    cancelled: &AtomicBool,
) -> Result<Audio, String> {
    if cancelled.load(Relaxed) {
        return Err("Audition cancelled.".into());
    }
    let input = input.into();
    let result = || -> Result<Excerpt, Box<dyn std::error::Error>> {
        const BPM: f64 = 120.0;
        const TAIL_SECONDS: u64 = 4;
        let source_seconds = input.frames.len() as f64 / f64::from(input.sample_rate);
        let freeze = ndms_effects::builtin_parameters(patch.builtin_kind as u32)
            .filter(|_| matches!(patch.builtin_kind, 2 | 3))
            .and_then(|parameters| {
                let setting = |name| {
                    let param = parameters.iter().position(|info| info.name == name)?;
                    let value = patch
                        .values
                        .get(param)
                        .copied()
                        .flatten()
                        .unwrap_or(parameters[param].default);
                    Some((param, value))
                };
                let (param, value) = setting("Freeze")?;
                if value < 0.5 {
                    return None;
                }
                let drain = if patch.builtin_kind == 2 {
                    let (_, pre_delay) = setting("Pre-Delay")?;
                    // Reverb's pre-delay spans 0–200 ms. Allow 1 ms for modulation and interpolation.
                    Duration::from_millis((f64::from(pre_delay) * 200.0).ceil() as u64 + 1)
                } else {
                    Duration::ZERO
                };
                Some((param, f64::from(value), drain))
            });
        let hold_time = Duration::from_secs_f64(source_seconds)
            + freeze.map_or(Duration::ZERO, |(_, _, drain)| drain);
        let mut session = ProjectSession::new(ProjectDocument::new());
        session.apply(
            session.stamp(),
            &[
                Command::SetTempo { bpm: BPM },
                Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Effect audition".into(),
                },
            ],
        )?;
        let track = session.track_id(0).expect("audition audio track");
        session.apply(
            session.stamp(),
            &[
                Command::ApplyDevicePreset {
                    target: PresetTarget::Append(track),
                    patch,
                    tag: None,
                },
                Command::SetVolume {
                    track,
                    value: FADER,
                },
            ],
        )?;
        if let Some((param, value, _)) = freeze {
            let device = session
                .device_id(track, DeviceKind::Audio, 0)
                .expect("audition effect");
            let hold = hold_time.as_secs_f64() * BPM / 60.0;
            let before_hold = (hold - BPM / (60.0 * f64::from(SAMPLE_RATE))).max(0.0);
            // Let the isolated effect take in the demo before freezing its buffer.
            session.apply(
                session.stamp(),
                &[(before_hold, 0.0), (hold, value)].map(|(beat, value)| {
                    Command::SetAutomationPoint {
                        target: AutomationTarget::Device { device, param },
                        beat,
                        point: Some(AutomationPoint { value, curve: 0.0 }),
                    }
                }),
            )?;
        }
        let asset = PreparedAudio::stage(input, 2)?;
        let (document, _) = session.document().with_prepared_audio_clip(0, asset, 0.0)?;
        Ok(Excerpt {
            document,
            phrase: (hold_time.as_secs_f64() * f64::from(SAMPLE_RATE)).round() as u64,
            tail: TAIL_SECONDS * u64::from(SAMPLE_RATE),
            rolling: true,
        })
    };
    // Effects such as Utility Mute can intentionally produce exact silence.
    render_document(result().map_err(|error| error.to_string())?, cancelled)
}

fn kit_by_id(id: &str) -> Option<&'static ndms_instruments::factory_kits::Kit> {
    ndms_instruments::factory_kits::factory_kits()
        .iter()
        .find(|kit| kit.id == id)
}

fn kit_excerpt(id: &str, rhythm: bool, cancelled: &AtomicBool) -> Result<Excerpt, String> {
    let kit = kit_by_id(id).ok_or("Unknown factory drum kit.")?;
    let phrase = Phrase {
        notes: input::kit_groove(f64::from(kit.swing)),
        beats: 8.0,
        tail: 2.5,
        rolling: false,
    };
    kit_notes(id, rhythm, phrase, demo::kit_tempo(&kit.blurb), cancelled)
}

fn kit_notes(
    id: &str,
    rhythm: bool,
    phrase: Phrase,
    bpm: f64,
    cancelled: &AtomicBool,
) -> Result<Excerpt, String> {
    let result = || -> Result<Excerpt, Box<dyn std::error::Error>> {
        let recipe = ndms_session::FactoryKitRecipe::find(id).ok_or("Unknown factory drum kit.")?;
        let prepared = recipe.prepare(|| cancelled.load(Relaxed))?;
        let mut session = ProjectSession::new(ProjectDocument::new());
        let reservation = session.reserve_track();
        let track = reservation.id();
        session.apply(
            session.stamp(),
            &[
                Command::SetTempo { bpm },
                Command::CreateReservedFactoryKitTrack {
                    reservation,
                    rhythm,
                    kit: prepared,
                },
                Command::SetVolume {
                    track,
                    value: FADER,
                },
                Command::CreateMidiClip {
                    track,
                    start_beat: 0.0,
                    length_beats: phrase.beats,
                },
                Command::AppendMidiNotes {
                    track,
                    index: 0,
                    notes: phrase.notes,
                },
            ],
        )?;
        Ok(Excerpt {
            document: session.document().clone(),
            phrase: phrase_frames(phrase.beats, bpm),
            tail: (phrase.tail * f64::from(SAMPLE_RATE)) as u64,
            rolling: phrase.rolling,
        })
    };
    result().map_err(|error| error.to_string())
}

#[cfg(test)]
mod phrase_tests;
#[cfg(test)]
mod routing_tests;

#[cfg(test)]
mod tests {
    use super::super::presets::Preset;
    use super::*;

    fn patch(preview: DevicePreview) -> PresetPatch {
        match preview.subject {
            Subject::Notes(patch, ..) | Subject::Effect(patch) => patch,
            Subject::Kit { .. } => unreachable!(),
        }
    }

    #[test]
    fn midi_audition_plays_a_single_delayed_channel_ten_hit() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("crash.mid");
        let track = [
            0, 0xff, 0x51, 3, 0x0f, 0x42, 0x40, // 60 BPM
            0x83, 0x60, 0x99, 49, 100, // GM crash cymbal at beat 1 (480 ticks)
            0x81, 0x70, 0x89, 49, 0, // note off at beat 1.5
            0, 0xff, 0x2f, 0,
        ];
        let mut smf = b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk".to_vec();
        smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
        smf.extend_from_slice(&track);
        std::fs::write(&path, smf).unwrap();

        let audio = render_midi(&path, &AtomicBool::new(false)).unwrap();
        let hit = audio.sample_rate as usize;
        let first_sound = audio.frames.iter().position(|frame| *frame != [0.0; 2]);
        assert!(
            first_sound.is_some_and(|frame| (hit..hit + 128).contains(&frame)),
            "expected the first sound at the MIDI note, got {first_sound:?}"
        );
        assert!(
            audio.frames[hit..hit + 6000]
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.001),
            "the crash must be audible"
        );
        assert!(
            audio.frames[hit * 3..]
                .iter()
                .flatten()
                .all(|sample| sample.abs() < 1e-5),
            "the instrument must not add an automatic beat"
        );
    }

    #[test]
    fn effect_demo_changes_the_input() {
        let ctx = AtomicBool::new(false);
        let preview = DevicePreview::builtin("EQ-8", DeviceKind::Audio, 0).unwrap();
        let automatic = Plan::new(preview.clone(), Demo::Auto, None)
            .render(&ctx)
            .unwrap();
        let missing = Plan::new(preview.clone(), Demo::Sample, None)
            .render(&ctx)
            .unwrap();
        assert_eq!(automatic.frames, missing.frames);
        let keys = Plan::new(preview.clone(), Demo::Keys, None)
            .render(&ctx)
            .unwrap();
        let bass = Plan::new(preview.clone(), Demo::Bass, None)
            .render(&ctx)
            .unwrap();
        assert!(
            keys.frames
                .iter()
                .zip(bass.frames)
                .any(|(keys, bass)| (keys[0] - bass[0]).abs() > 0.05)
        );
    }

    #[test]
    fn effect_preview_uses_the_selected_signal_and_rejects_a_stale_sample() {
        let ctx = AtomicBool::new(false);
        let preview = DevicePreview::builtin("EQ-8", DeviceKind::Audio, 0).unwrap();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap().join("tone.wav");
        let frames = (0..48_000)
            .map(|index| {
                let tone = (std::f32::consts::TAU * 440.0 * index as f32 / 48_000.0).sin() * 0.25;
                [tone, -tone]
            })
            .collect();
        Audio {
            sample_rate: 48_000,
            frames,
        }
        .write_wav(&path)
        .unwrap();
        let selected = SampleInput::new(path.clone());
        let plan = Plan::new(preview.clone(), Demo::Sample, Some(selected));
        let audio = plan.clone().render(&ctx).unwrap();
        let pcm = Sample::from_audio(audio, 2, None, None).unwrap();
        // The test channels have opposite polarity, so check one channel
        // before the preview scope sums them to mono.
        use super::super::spectrum;
        let channel = std::array::from_fn(|i| pcm.samples[pcm.samples.len() / 2 + i][0]);
        let plot = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600., 72.));
        let peak = spectrum::curve(&channel, pcm.rate, plot)
            .into_iter()
            .min_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap();
        let hz = 30. * (20_000.0f32 / 30.).powf(peak.x / plot.width());
        assert!(
            (410.0..=465.0).contains(&hz) && peak.y < 28.,
            "{hz} Hz, {} dB",
            -peak.y
        );
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(plan.render(&ctx), Err(message) if message.contains("changed")));
        let missing = Plan::new(preview, Demo::Sample, Some(SampleInput::new(path)));
        assert!(matches!(missing.render(&ctx), Err(message) if message.contains("unavailable")));
    }

    #[test]
    fn cached_preview_click_restarts_the_same_signal_at_the_chosen_fraction() {
        use super::super::BrowserState;
        use egui::{CentralPanel, Event, RawInput};

        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut browser = BrowserState::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        for bpm in [109., 139.] {
            session
                .apply(session.stamp(), &[Command::SetTempo { bpm }])
                .unwrap();
        }
        let after = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let generation = stamp.generation;
        browser.sync_preset_preview_generation(generation);
        let plan = Plan::new(
            DevicePreview::builtin("EQ-8", DeviceKind::Audio, 0).unwrap(),
            Demo::Auto,
            None,
        );
        let audio = Audio {
            sample_rate: 8192,
            frames: vec![[0.125; 2]; 8192],
        };
        let pcm = Arc::new(Sample::from_audio(audio, 2, None, None).unwrap());
        browser.preset_preview.current = Some(Ok(plan.clone()));
        browser.preset_preview.remember(Audition {
            state: State::Ready(pcm.clone()),
            generation,
            plan,
            start_fraction: 0.,
        });
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        browser.show_preset_preview(ui, generation, false);
                    });
                },
            )
        };
        let output = frame(vec![]);
        let rect = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                // PreviewPlayer.cs:1055.
                egui::Shape::Rect(well)
                    if well.fill == theme::role("BgSunken") && well.rect.height() == 46. =>
                {
                    Some(well.rect)
                }
                _ => None,
            })
            .expect("cached waveform");
        let pos = rect.center();
        let click = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(pos), click(true)]);
        frame(vec![click(false)]);
        browser.pump(&ctx, &mut session, None, 0.).unwrap();
        let playing = browser.audition.unwrap();
        assert_eq!(playing.start_fraction, 0.5);
        assert!(matches!(playing.state, State::Ready(ref ready) if Arc::ptr_eq(&pcm, ready)));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(session.can_undo() && session.can_redo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    #[test]
    fn frozen_audio_effect_presets_hold_the_demo_after_the_source_ends() {
        let cancelled = AtomicBool::new(false);
        let tone = |gain: f32| Audio {
            sample_rate: SAMPLE_RATE,
            frames: (0..SAMPLE_RATE)
                .map(|index| {
                    let phase = std::f32::consts::TAU * 440.0 * index as f32 / SAMPLE_RATE as f32;
                    [gain * phase.sin(); 2]
                })
                .collect(),
        };
        let end = SAMPLE_RATE as usize;
        for (id, drain_ms) in [("reverb/Stone Hold", 27), ("delay/Tape Hold", 0)] {
            let factory = ndms_session::preset::factory_catalog()
                .iter()
                .find(|preset| preset.id == id)
                .unwrap();
            let frozen = patch(rows::Item::Factory(factory).preview(&[]).unwrap());
            let mut unfrozen = frozen.clone();
            let freeze = ndms_effects::builtin_parameters(frozen.builtin_kind as u32)
                .unwrap()
                .iter()
                .position(|info| info.name == "Freeze")
                .unwrap();
            unfrozen.values[freeze] = Some(0.0);
            let held = render_audio_effect(frozen.clone(), tone(0.5), &cancelled).unwrap();
            let decaying = render_audio_effect(unfrozen, tone(0.5), &cancelled).unwrap();

            // A frozen tail never dies, so it takes all four seconds (PresetAudition.cs 184).
            assert_eq!(held.frames.len(), end * 5 + end * drain_ms / 1000);
            assert!(
                held.frames[end..]
                    .iter()
                    .flatten()
                    .any(|sample| sample.abs() > 0.001),
                "{id}"
            );
            assert!(
                held.frames[end..]
                    .iter()
                    .zip(&decaying.frames[end..])
                    .any(|(held, decaying)| (held[0] - decaying[0]).abs() > 0.001),
                "{id} should hold rather than decay"
            );
            let silence = render_audio_effect(frozen, tone(0.0), &cancelled).unwrap();
            assert!(
                silence.frames.iter().all(|frame| *frame == [0.0; 2]),
                "{id}"
            );
        }
    }

    #[test]
    fn frozen_factory_previews_capture_a_sample_shorter_than_reverb_pre_delay() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().canonicalize().unwrap();
        let frames = SAMPLE_RATE as usize / 100;
        let audition = |id, path: &std::path::Path| {
            let factory = ndms_session::preset::factory_catalog()
                .iter()
                .find(|preset| preset.id == id)
                .unwrap();
            let preview = rows::Item::Factory(factory).preview(&[]).unwrap();
            Plan::new(
                preview,
                Demo::Sample,
                Some(SampleInput::new(path.to_path_buf())),
            )
            .render(&AtomicBool::new(false))
            .unwrap()
        };

        for gain in [0.5, 0.0] {
            let path = directory.join(format!("pulse-{gain}.wav"));
            Audio {
                sample_rate: SAMPLE_RATE,
                frames: (0..frames)
                    .map(|index| {
                        let phase =
                            std::f32::consts::TAU * 600.0 * index as f32 / SAMPLE_RATE as f32;
                        [gain * phase.sin(); 2]
                    })
                    .collect(),
            }
            .write_wav(&path)
            .unwrap();
            for (id, drain_ms) in [("reverb/Stone Hold", 27), ("delay/Tape Hold", 0)] {
                let pcm = audition(id, &path);
                if gain > 0.0 {
                    assert_eq!(pcm.frames.len(), frames + 192_000 + 48 * drain_ms, "{id}");
                }
                assert!(
                    pcm.frames
                        .iter()
                        .flatten()
                        .all(|sample| sample.abs() <= 1.0),
                    "{id}"
                );
                if gain == 0.0 {
                    assert!(pcm.frames.iter().all(|frame| *frame == [0.0; 2]), "{id}");
                } else {
                    // The tail limit fades the last 300 ms.
                    let held_tail = &pcm.frames[pcm.frames.len() - 26_400..][..12_000];
                    assert!(
                        held_tail
                            .iter()
                            .flatten()
                            .any(|sample| sample.abs() > 0.001),
                        "{id} should hold the short source"
                    );
                }
            }
        }
    }

    #[test]
    fn effect_audition_preserves_mute_and_caps_over_full_scale_output() {
        let preview = patch(DevicePreview::builtin("Utility", DeviceKind::Audio, 4).unwrap());
        let cancelled = AtomicBool::new(false);
        let source = || Audio {
            sample_rate: SAMPLE_RATE,
            frames: vec![[0.5, 0.25]; 2400],
        };
        let mut boosted = preview.clone();
        boosted.values[0] = Some(24.0);
        let loud = render_audio_effect(boosted, source(), &cancelled).unwrap();
        assert!(
            loud.frames
                .iter()
                .flatten()
                .all(|sample| sample.abs() <= 1.0)
        );
        assert!(
            loud.frames
                .iter()
                .any(|[left, right]| *left >= 0.9 && (left * 0.5 - right).abs() < 1e-4)
        );

        let mut muted = preview;
        muted.values[6] = Some(1.0);
        let quiet = render_audio_effect(muted, source(), &cancelled).unwrap();
        assert!(quiet.frames.iter().all(|frame| *frame == [0.0; 2]));
    }

    #[test]
    fn browser_play_defaults_produce_audio_for_each_offered_device() {
        let devices: Vec<_> = [DeviceKind::Instrument, DeviceKind::Audio, DeviceKind::Midi]
            .into_iter()
            .flat_map(|stage| {
                crate::devices_editor::available_devices(stage)
                    .into_iter()
                    .map(move |(kind, slug)| (stage, kind, slug))
            })
            .filter(|&(stage, kind, _)| DevicePreview::supports(stage, kind))
            .collect();
        let silent = |(stage, kind, slug): (DeviceKind, i32, _)| {
            let preview = DevicePreview::builtin(slug, stage, kind)
                .unwrap_or_else(|| panic!("no preview for {slug}"));
            let rendered = Plan::new(preview, Demo::Auto, None)
                .render(&AtomicBool::new(false))
                .unwrap_or_else(|error| panic!("preview {slug}: {error}"));
            !rendered
                .frames
                .iter()
                .take(SAMPLE_RATE as usize)
                .flatten()
                .any(|sample| sample.abs() > 0.001)
        };
        // Each preview lasts several seconds, so render a few at a time.
        let silent: Vec<_> = std::thread::scope(|scope| {
            let parts: Vec<_> = (0..4)
                .map(|part| {
                    let (devices, silent) = (&devices, &silent);
                    scope.spawn(move || {
                        let devices = devices.iter().copied().skip(part).step_by(4);
                        devices
                            .filter(|&device| silent(device))
                            .map(|(_, _, slug)| slug)
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            parts
                .into_iter()
                .flat_map(|part| part.join().unwrap())
                .collect()
        });
        assert!(silent.is_empty(), "silent built-in previews: {silent:?}");
    }

    #[test]
    fn grain_bits_audition_uses_the_selected_sample_with_a_single_test_note() {
        let cancelled = AtomicBool::new(false);
        let test = |id| {
            let row = ndms_session::preset::factory_catalog()
                .iter()
                .find(|row| row.id == id)
                .unwrap();
            let preview = rows::Item::Factory(row).preview(&[]).unwrap();
            let phrase = Phrase {
                notes: vec![input::note(60, 0.0, 1.0, 0.7)],
                beats: 4.0,
                tail: 0.0,
                rolling: false,
            };
            let excerpt = preset_notes(patch(preview), phrase, 120.0, None, &cancelled).unwrap();
            let sampler = &excerpt.document.manifest()["tracks"][0]["instrument"]["sampler"];
            assert_eq!(
                ndms_session::preset::GrainSource::from_sampler(sampler),
                Some(ndms_session::preset::GrainSource::Bits)
            );
            let audio = render(excerpt, &cancelled).unwrap();
            assert!(audio.frames.iter().flatten().any(|v| v.abs() > 0.001));
            audio.frames
        };
        let spray = test("grain/Glitch Spray");
        let rain = test("grain/Bit Rain");
        assert!(
            spray
                .iter()
                .zip(rain)
                .any(|(a, b)| (a[0] - b[0]).abs() > 0.01)
        );
    }

    #[test]
    fn factory_grain_and_mosaic_rows_render_their_source() {
        let render = |id| {
            let preset = ndms_session::preset::browser_factory_catalog()
                .find(|preset| preset.id == id)
                .unwrap();
            let preview = rows::Item::Factory(preset).preview(&[]).unwrap();
            let audio = Plan::new(preview, Demo::Auto, None)
                .render(&AtomicBool::new(false))
                .unwrap_or_else(|error| panic!("preview {id}: {error}"));
            assert!(
                audio
                    .frames
                    .iter()
                    .flatten()
                    .any(|sample| sample.abs() > 0.001)
            );
            audio.frames
        };
        let cloud = render("grain/Half Frozen");
        let dry = render("grain/Plain Sampler");
        assert!(
            cloud
                .iter()
                .zip(dry)
                .any(|(cloud, dry)| (cloud[0] - dry[0]).abs() > 0.01)
        );
        render("mosaic/Init");
        let pad = render("mosaic/Warm Pad Filtered");
        let bells = render("mosaic/Music Box");
        assert!(
            pad.iter()
                .zip(bells)
                .any(|(a, b)| (a[0] - b[0]).abs() > 0.001)
        );
    }

    #[test]
    fn a_twin_sequence_row_plays_its_own_notes() {
        let preset = ndms_session::preset::browser_factory_catalog()
            .find(|preset| preset.id == "twin/Morph Sequence")
            .unwrap();
        // The patch that the row previews.
        let patch = preset.patch(false).unwrap();
        let peak = |patch| {
            let excerpt = preset_excerpt(patch).unwrap();
            let mut renderer = ndms_engine::Renderer::prepare(&excerpt.document, 48_000).unwrap();
            let rendered = renderer.render(48_000, 128).unwrap().frames;
            rendered
                .iter()
                .flatten()
                .fold(0.0_f32, |a, b| a.max(b.abs()))
        };
        assert!(peak(patch.clone()) > 0.01);
        // The sequencer runs in both. Without the notes of the preset it has nothing to play.
        let blank = ndms_instruments::twin_authoring::TwinProgram::read(None).unwrap();
        let blank = patch.with_twin_patterns(blank.preset_patterns().unwrap());
        assert!(peak(blank.unwrap()) < 1e-6);
    }

    #[test]
    fn mosaic_row_preview_matches_the_preset_loaded_on_a_track() {
        let cancelled = AtomicBool::new(false);
        let row = ndms_session::preset::browser_factory_catalog()
            .find(|preset| preset.id == "mosaic/Warm Pad")
            .unwrap();
        let preview = rows::Item::Factory(row).preview(&[]).unwrap();
        let preview = Plan::new(preview, Demo::Auto, None)
            .render(&cancelled)
            .unwrap();

        let sound = factory_mosaic_presets()
            .iter()
            .find(|preset| preset.name == "Warm Pad")
            .unwrap();
        let preset = PreparedFactoryMosaicPreset::prepare(sound, || false).unwrap();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let create = Command::CreateTrack {
            kind: TrackKind::Instrument,
            name: "Loaded".into(),
        };
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 120.0 }, create])
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[
                    Command::InsertDevice {
                        track,
                        kind: DeviceKind::Instrument,
                        builtin_kind: 17,
                        index: 0,
                    },
                    Command::LoadFactoryMosaicPreset {
                        track,
                        chain: None,
                        preset,
                    },
                    // Two bars at unity gain (PresetAudition.cs 246-248).
                    Command::SetVolume {
                        track,
                        value: FADER,
                    },
                    Command::CreateMidiClip {
                        track,
                        start_beat: 0.0,
                        length_beats: 8.0,
                    },
                    Command::AppendMidiNotes {
                        track,
                        index: 0,
                        notes: Input::Pad.phrase().notes,
                    },
                ],
            )
            .unwrap();
        let loaded = Excerpt {
            document: session.document().clone(),
            phrase: 4 * u64::from(SAMPLE_RATE),
            tail: 4 * u64::from(SAMPLE_RATE) + u64::from(SAMPLE_RATE) / 2,
            rolling: false,
        };
        assert!(preview.frames == render(loaded, &cancelled).unwrap().frames);
    }

    #[test]
    fn arpeggiator_renders_a_bounded_audible_excerpt() {
        let patch = patch(DevicePreview::builtin("Arp", DeviceKind::Midi, 0).unwrap());
        let pcm = render_phrase(
            patch,
            Input::Arpeggiate.phrase(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        // Two bars and up to two seconds of tail (PresetAudition.cs 325).
        assert!((192_000..=288_000).contains(&pcm.frames.len()));
        assert!(
            pcm.frames
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.001)
        );
    }

    #[test]
    fn saved_arp_hold_preview_latches_after_key_release_and_honors_cancellation() {
        let arp = ndms_midi_effects::MidiEffectKind::Arpeggiator;
        let hold_index = (0..arp.param_count())
            .find(|&index| arp.param(index).unwrap().name == "Hold")
            .unwrap();
        let plan = |hold: f32| {
            let mut params = ndms_midi_effects::parameter_values(&json!({"kind": 0})).unwrap();
            params[hold_index] = hold;
            let preset: Preset = serde_json::from_value(json!({
                "name": "Arp press and release", "family": "Midi", "kind": 0, "params": params
            }))
            .unwrap();
            Plan::new(
                rows::Item::Saved(0).preview(&[preset]).unwrap(),
                Demo::Auto,
                None,
            )
        };

        let cancelled = AtomicBool::new(false);
        let held = plan(1.0);
        let excerpt = preset_excerpt(patch(held.preview.clone())).unwrap();
        // Arpeggiator.cpp:158,184 repeats a latched chord and Nota sets no end for the song.
        let endless = ndms_engine::Renderer::prepare(&excerpt.document, SAMPLE_RATE).unwrap();
        assert_eq!(endless.duration_frames(), u64::MAX);
        let held = held.render(&cancelled).unwrap();
        let released = plan(0.0).render(&cancelled).unwrap();
        assert_eq!(held.sample_rate, released.sample_rate);
        // The latched run fills its two-second tail and fades. The released one stops early
        // (PresetAudition.cs 325, io/Audition.cpp 344-371).
        assert_eq!(held.frames.len(), 192_000 + 96_000);
        assert!(released.frames.len() < held.frames.len());
        assert_eq!(held.frames.last(), Some(&[0.0; 2]));
        let late_peak = |audio: Audio| {
            audio
                .frames
                .iter()
                .take(264_000)
                .skip(240_000)
                .flatten()
                .map(|sample| sample.abs())
                .fold(0.0, f32::max)
        };
        assert!(late_peak(held) > late_peak(released) + 0.001);

        cancelled.store(true, Relaxed);
        assert!(
            matches!(plan(1.0).render(&cancelled), Err(error) if error == "Audition cancelled.")
        );
    }

    #[test]
    fn instrument_preset_audition_builds_one_isolated_track_with_the_keys_phrase() {
        let params = ndms_instruments::parameter_values(0, None).unwrap();
        let preset: Preset = serde_json::from_value(serde_json::json!({
            "name": "Preview", "family": "Instrument", "kind": 0, "params": params
        }))
        .unwrap();
        let excerpt = preset_excerpt(preset.audition_patch().unwrap()).unwrap();
        let tracks = excerpt.document.manifest()["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 1);
        let clips = tracks[0]["midiClips"].as_array().unwrap();
        let notes = clips[0]["notes"].as_array().unwrap();
        // PresetAudition.cs 268-272.
        assert_eq!(notes.len(), 20);
        assert_eq!(notes[0]["pitch"], 48);
        let mut renderer = ndms_engine::Renderer::prepare(&excerpt.document, 48_000).unwrap();
        let rendered = renderer.render(2_048, 128).unwrap();
        assert!(rendered.frames.iter().any(|frame| frame[0].abs() > 0.001));
    }

    #[test]
    fn midi_effect_preset_audition_plays_through_an_instrument() {
        let params = ndms_midi_effects::parameter_values(&serde_json::json!({"kind": 2})).unwrap();
        let preset: Preset = serde_json::from_value(serde_json::json!({
            "name": "MIDI preview", "family": "Midi", "kind": 2, "params": params
        }))
        .unwrap();
        let excerpt = preset_excerpt(preset.audition_patch().unwrap()).unwrap();
        let mut renderer = ndms_engine::Renderer::prepare(&excerpt.document, 48_000).unwrap();
        let rendered = renderer.render(12_000, 128).unwrap();
        assert!(rendered.frames.iter().any(|frame| frame[0].abs() > 0.001));
    }

    #[test]
    fn audio_effect_preset_audition_processes_its_isolated_source() {
        let params: Vec<_> = ndms_effects::builtin_parameters(4)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        let peak = |params| {
            let preset: Preset = serde_json::from_value(serde_json::json!({
                "name": "Utility preview", "family": "Audio", "kind": 4, "params": params
            }))
            .unwrap();
            let excerpt = preset_excerpt(preset.audition_patch().unwrap()).unwrap();
            let mut renderer = ndms_engine::Renderer::prepare(&excerpt.document, 48_000).unwrap();
            renderer
                .render(2_048, 128)
                .unwrap()
                .frames
                .iter()
                .map(|frame| frame[0].abs())
                .fold(0.0_f32, f32::max)
        };

        assert!(peak(&params) > 0.001);
        let mut muted = params.clone();
        muted[6] = 1.0;
        assert!(peak(&muted) < 1e-6);
    }
}

#[derive(Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub(super) auto: bool,
    pub(super) demo: Demo,
    pub(super) spectrum: bool,
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) selected: Option<egui::Id>,
    pub(super) last_click: Option<(egui::Id, f64)>,
    pub(super) scroll: Option<egui::Id>,
    pub(super) generation: Option<u64>,
    pub(super) current: Option<Result<Plan, &'static str>>,
    pub(super) next: Option<Plan>,
    pub(super) sample: Option<std::path::PathBuf>,
    warm: Option<Audition>,
    cache: std::collections::VecDeque<Audition>,
    failed: Option<Plan>,
    worker: Option<Worker>,
}

impl Panel {
    pub(super) fn shutdown(&mut self, shutdown: &mut crate::shutdown::Shutdown) {
        self.reset_selection();
        if let Some(mut worker) = self.worker.take()
            && let Some(thread) = worker.thread.take()
        {
            shutdown.join("preset preview", thread, |()| Ok(()));
        }
    }

    pub(super) fn retire(&mut self) {
        self.warm = None;
        self.failed = None;
    }

    pub(super) fn reset_selection(&mut self) {
        self.selected = None;
        self.last_click = None;
        self.scroll = None;
        self.current = None;
        self.next = None;
        self.cache.clear();
        self.retire();
    }

    pub(super) fn cancel_unrelated(&mut self) {
        if self.warm.as_ref().is_some_and(|work| {
            self.current.as_ref().and_then(|plan| plan.as_ref().ok()) != Some(&work.plan)
                && self.next.as_ref() != Some(&work.plan)
        }) {
            self.warm = None;
        }
    }

    fn prepare(&mut self, ctx: &Context, plan: Plan, generation: u64) -> Result<Audition, String> {
        if self.worker.is_none() {
            self.worker = Some(Worker::new()?);
        }
        Ok(Audition::prepare(
            self.worker.as_ref().expect("audition worker"),
            ctx,
            plan,
            generation,
        ))
    }

    pub(super) fn play(
        &mut self,
        ctx: &Context,
        plan: Plan,
        generation: u64,
    ) -> Result<Audition, String> {
        if let Some(audition) = self.cached(&plan, generation).and_then(Audition::replay) {
            return Ok(audition);
        }
        if let Some(warm) = self.warm.take()
            && warm.generation == generation
            && warm.plan == plan
        {
            return Ok(warm);
        }
        self.prepare(ctx, plan, generation)
    }

    pub(super) fn warm(&mut self, ctx: &Context, active: Option<&Audition>, generation: u64) {
        if let Some(warm) = &mut self.warm {
            match warm.ready() {
                Ok(false) => return,
                Ok(true) => {
                    if let Some(ready) = self.warm.take() {
                        self.remember(ready);
                    }
                }
                Err(_) => self.failed = self.warm.take().map(|warm| warm.plan),
            }
        }
        if active.is_some_and(|task| task.replay().is_none()) {
            return;
        }
        let candidate = self
            .current
            .as_ref()
            .and_then(|plan| plan.as_ref().ok())
            .into_iter()
            .chain(self.next.as_ref())
            .find(|plan| {
                self.cached(plan, generation).is_none()
                    && self.failed.as_ref() != Some(*plan)
                    && active.is_none_or(|task| &task.plan != *plan)
            });
        if let Some(plan) = candidate {
            self.warm = self.prepare(ctx, plan.clone(), generation).ok();
        }
    }

    #[cfg(test)]
    pub(super) fn wait_for_warm(&mut self) {
        if let Some(warm) = &mut self.warm {
            warm.wait_until_prepared();
        }
    }

    pub(super) fn cached(&self, plan: &Plan, generation: u64) -> Option<&Audition> {
        self.cache
            .iter()
            .find(|item| &item.plan == plan && item.generation == generation)
    }

    pub(super) fn remember(&mut self, task: Audition) {
        self.cache
            .retain(|item| item.plan != task.plan || item.generation != task.generation);
        self.cache.push_back(task);
        if self.cache.len() > 2 {
            self.cache.pop_front();
        }
    }
}
