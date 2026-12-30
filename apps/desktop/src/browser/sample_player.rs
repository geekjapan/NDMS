// SPDX-License-Identifier: AGPL-3.0-only
// Browser player behavior follows Nota PreviewPlayer.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::Duration;

use eframe::egui::{self, Context, Rect, Sense, Stroke, TextStyle, Ui, pos2, vec2};
use ndms_import::Waveform;
use ndms_io::SamplePreview;
use ndms_media::WavEncoding;
use serde::{Deserialize, Serialize};

use super::sample_index::{Signature, signature};
use super::{audition, is_midi, kit_samples};
use crate::{playback::Playback, settings::Translation, theme};

const PREVIEW_HEAD_FRAMES: usize = 256 * 1024;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub(super) auto: bool,
    repeat: bool,
    volume: f32,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            auto: true,
            repeat: false,
            volume: 0.7,
        }
    }
}

/// What a strip gives up in a narrow browser, cheapest loss first (PreviewPlayer.cs:633-685):
/// the caption of Auto, the total time, the volume slider, Loop with the view button, and the
/// time. Play, Auto and the speaker always stay.
#[derive(Clone, Copy)]
pub(super) struct Fit(u8);

impl Fit {
    const SLIDER: f32 = 64.0;

    /// Fit what follows the Play button into the rest of the row.
    pub(super) fn new(ui: &Ui, now: &str, total: &str, view: bool) -> Self {
        let tr = &Translation::shared(ui.ctx());
        let gap = ui.spacing().item_spacing.x;
        let padding = 2.0 * ui.spacing().button_padding.x;
        let button =
            |label: &str| text_width(ui, tr.text(label), TextStyle::Button) + padding + gap;
        let time = |text: &str| text_width(ui, theme::secondary(text), TextStyle::Body);
        let toggles = button("Loop")
            + if view {
                let views = ["SPEC", "WAVE"].map(|label| {
                    text_width(ui, theme::secondary(tr.text(label)), TextStyle::Button)
                });
                views[0].max(views[1]) + padding + gap
            } else {
                0.0
            };
        let volume = Self::SLIDER + gap + text_width(ui, tr.text("Volume"), TextStyle::Body);
        let width = |level: u8| {
            let shown =
                |limit: u8, width: f32, folded: f32| if level < limit { width } else { folded };
            shown(1, button("Auto"), button("●"))
                + shown(2, time(total), 0.0)
                + shown(3, volume, 24.0)
                + shown(4, toggles, 0.0)
                + shown(5, time(now) + if now.is_empty() { 0.0 } else { gap }, 0.0)
        };
        let room = ui.available_size_before_wrap().x;
        Self((0..5).find(|level| width(*level) <= room).unwrap_or(5))
    }

    fn total(self) -> bool {
        self.0 < 2
    }

    fn time(self) -> bool {
        self.0 < 5
    }
}

fn text_width(ui: &Ui, text: impl Into<egui::WidgetText>, style: TextStyle) -> f32 {
    let wrap = Some(egui::TextWrapMode::Extend);
    text.into()
        .into_galley(ui, wrap, f32::INFINITY, style)
        .size()
        .x
}

impl Preferences {
    fn volume(&self) -> f32 {
        self.volume.clamp(0.0, 1.0)
    }

    fn gain(&self) -> f32 {
        self.volume().powi(2)
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut Ui,
        voice: Option<&SamplePreview>,
        mut spectrum: Option<&mut bool>,
        fit: Fit,
    ) -> bool {
        let fold_toggles = fit.0 >= 4;
        let mut changed = false;
        if !fold_toggles {
            changed |= self.toggles(ui, voice, spectrum.take());
        }
        if fit.0 < 3 {
            changed |= self.volume_slider(ui, voice, Fit::SLIDER);
        } else {
            let speaker = volume_button(ui, self.volume());
            egui::Popup::menu(&speaker)
                .align(egui::RectAlign::TOP_START)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    changed |= self.volume_slider(ui, voice, 110.);
                    if fold_toggles {
                        ui.horizontal(|ui| {
                            changed |= self.toggles(ui, voice, spectrum);
                        });
                    }
                });
        }
        changed
    }

    fn toggles(
        &mut self,
        ui: &mut Ui,
        voice: Option<&SamplePreview>,
        spectrum: Option<&mut bool>,
    ) -> bool {
        let tr = &Translation::shared(ui.ctx());
        use crate::workspace_ui::project_focus;
        let mut changed = false;
        let repeat = ui
            .selectable_label(self.repeat, tr.text("Loop"))
            .on_hover_text(tr.text("Repeat preview"));
        if project_focus(ui, repeat).clicked() {
            self.repeat = !self.repeat;
            if let Some(voice) = voice {
                voice.set_repeat(self.repeat);
            }
            changed = true;
        }
        if let Some(spectrum) = spectrum {
            let view = ui
                .add(theme::quiet_button(if *spectrum {
                    tr.text("SPEC")
                } else {
                    tr.text("WAVE")
                }))
                .on_hover_text(tr.text("Switch preview waveform and spectrum"));
            if project_focus(ui, view).clicked() {
                *spectrum = !*spectrum;
                changed = true;
            }
        }
        changed
    }

    fn volume_slider(&mut self, ui: &mut Ui, voice: Option<&SamplePreview>, width: f32) -> bool {
        let tr = &Translation::shared(ui.ctx());
        let entry = ui.id().with("preview-level");
        let before = self.volume();
        let mut volume = before;
        let changed = if let Some(text) = ui.data(|data| data.get_temp::<String>(entry)) {
            match type_level(ui, entry, text, width) {
                Some(typed) => volume = typed,
                None => return false,
            }
            volume != before
        } else {
            ui.spacing_mut().slider_width = width;
            let slider = ui.add(
                egui::Slider::new(&mut volume, 0.0..=1.0)
                    .text(tr.text("Volume"))
                    .show_value(false),
            );
            // The slider reports drags only.
            let click = ui.interact(slider.rect, entry.with("click"), egui::Sense::click());
            if ui.input(|input| input.modifiers.alt) {
                volume = before;
                if click.clicked() {
                    ui.data_mut(|data| data.insert_temp(entry, level_text(before)));
                }
            } else if crate::workspace_ui::pointer_double_click(&click) {
                volume = 1.0;
            }
            slider.on_hover_text(volume_hint(tr, volume));
            volume != before
        };
        if changed {
            self.volume = volume;
            if let Some(voice) = voice {
                voice.set_gain(self.gain());
            }
        }
        changed
    }
}

/// The fader position in dB, as Nota PreviewPlayer.cs 1191 writes it into its entry.
fn level_text(volume: f32) -> String {
    let level = f64::from(volume);
    if level <= 0.001 {
        "−∞ dB".into()
    } else {
        format!("{:.1} dB", 20. * level.log10()).replace('-', "−")
    }
}

/// Draws the entry of the preview level. Enter or a click elsewhere sets it, Esc keeps it.
fn type_level(ui: &mut Ui, entry: egui::Id, mut text: String, width: f32) -> Option<f32> {
    let started = entry.with("started");
    let field = ui.add(
        egui::TextEdit::singleline(&mut text)
            .id(entry.with("field"))
            .desired_width(width),
    );
    let tr = &Translation::shared(ui.ctx());
    let label = tr.text("Preview volume");
    ui.ctx()
        .accesskit_node_builder(field.id, |node| node.set_label(label));
    if ui.data(|data| data.get_temp::<bool>(started)).is_none() {
        field.request_focus();
        crate::mixer::select_all(ui, field.id, &text);
        ui.data_mut(|data| data.insert_temp(started, true));
        return None;
    }
    if field.has_focus() {
        ui.data_mut(|data| data.insert_temp(entry, text));
        return None;
    }
    ui.data_mut(|data| {
        data.remove::<String>(entry);
        data.remove::<bool>(started);
    });
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        return None;
    }
    crate::mixer::parse_gain(&text, 1.0, -60.0).map(|level| level as f32)
}

fn volume_hint(tr: &Translation, volume: f32) -> String {
    let decibels = format!("{:.1}", 40. * volume.log10());
    tr.format("Preview volume · {0} dB", &[&decibels])
}

fn volume_button(ui: &mut Ui, volume: f32) -> egui::Response {
    let tr = &Translation::shared(ui.ctx());
    let button = ui
        .add_sized([24., 24.], egui::Button::new(""))
        .on_hover_text(volume_hint(tr, volume));
    button.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            button.enabled(),
            tr.text("Preview volume"),
        )
    });
    let center = button.rect.center();
    let color = ui.style().interact(&button).text_color();
    ui.painter().rect_filled(
        Rect::from_center_size(center - vec2(5., 0.), vec2(4., 5.)),
        0.,
        color,
    );
    let points = [(-5., -2.), (0., -6.), (0., 6.), (-5., 2.)];
    ui.painter().add(egui::Shape::convex_polygon(
        points
            .into_iter()
            .map(|(x, y)| center + vec2(x, y))
            .collect(),
        color,
        Stroke::NONE,
    ));
    let stroke = Stroke::new(1.5, color);
    if volume > 0. {
        for r in [3., 6.] {
            ui.painter().add(egui::Shape::line(
                vec![
                    center + vec2(r, -r * 0.65),
                    center + vec2(r + 1., 0.),
                    center + vec2(r, r * 0.65),
                ],
                stroke,
            ));
        }
    } else {
        ui.painter()
            .line_segment([center + vec2(2., 3.), center + vec2(7., -3.)], stroke);
    }
    crate::workspace_ui::project_focus(ui, button)
}

pub(super) fn auto_button(ui: &mut Ui, auto: &mut bool, hint: &str, fit: Fit) -> bool {
    let tr = &Translation::shared(ui.ctx());
    let caption = if fit.0 >= 1 { "●" } else { tr.text("Auto") };
    let button = ui.selectable_label(*auto, caption).on_hover_text(hint);
    button.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            button.enabled(),
            *auto,
            tr.text("Auto preview"),
        )
    });
    if crate::workspace_ui::project_focus(ui, button).clicked() {
        *auto = !*auto;
        return true;
    }
    false
}

#[derive(Default)]
pub(super) struct Player {
    source: Option<PathBuf>,
    load: Option<Load>,
    sample: Option<Sample>,
    play_from: Option<f64>,
    voice: Option<SamplePreview>,
    error: Option<String>,
}

struct Load {
    /// The start of a long file, which can play while the rest is read.
    head: Option<Sample>,
    progress: Receiver<Progress>,
    result: Receiver<Result<Sample, String>>,
    cancelled: Arc<AtomicBool>,
}

enum Progress {
    Head(Box<Sample>),
    /// The waveform so far (PreviewPlayer.cs 826-833).
    Waveform(Waveform),
}

impl Drop for Load {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

pub(super) struct Sample {
    file: Option<(PathBuf, Signature)>,
    pub(super) samples: Arc<Vec<[f32; 2]>>,
    pub(super) rate: u32,
    channels: u16,
    waveform: Waveform,
    metadata: String,
}

impl Sample {
    #[cfg(test)]
    pub(super) fn decode(source: PathBuf, cancelled: &AtomicBool) -> Result<Self, String> {
        Self::load(source, cancelled, |_| {})
    }

    fn load(
        source: PathBuf,
        cancelled: &AtomicBool,
        progress: impl Fn(Progress),
    ) -> Result<Self, String> {
        if cancelled.load(Ordering::Relaxed) {
            return Err("Audition cancelled.".into());
        }
        if let Some(sound) = kit_samples::Sound::find(&source) {
            let (audio, channels, encoding) = sound.preview();
            return Self::from_audio(audio, channels, encoding, None);
        }
        let before = signature(&source).ok_or("The selected sample's location changed.")?;
        let sample = if super::mosaic::supported(&source) {
            Self::from_audio(
                audition::render_mosaic(&source, cancelled)?,
                2,
                None,
                Some((source.clone(), before)),
            )?
        } else if is_midi(&source) {
            Self::from_audio(
                audition::render_midi(&source, cancelled)?,
                2,
                None,
                Some((source.clone(), before)),
            )?
        } else {
            let preview =
                ndms_import::Preview::open_import(&source).map_err(|err| err.to_string())?;
            let channels = preview.metadata().channels;
            let (head, waveform, encoding) = preview
                .overview(
                    PREVIEW_HEAD_FRAMES,
                    || cancelled.load(Ordering::Relaxed),
                    |head, frame_count, encoding| {
                        if !cancelled.load(Ordering::Relaxed) && signature(&source) == Some(before)
                        {
                            progress(Progress::Head(Box::new(Self::with_waveform(
                                head.clone(),
                                Waveform {
                                    frame_count,
                                    levels: Vec::new(),
                                },
                                channels,
                                encoding,
                                Some((source.clone(), before)),
                            ))));
                        }
                    },
                    |waveform| progress(Progress::Waveform(waveform)),
                )
                .map_err(|err| err.to_string())?;
            Self::with_waveform(
                head,
                waveform,
                channels,
                encoding,
                Some((source.clone(), before)),
            )
        };
        if signature(&source) != Some(before) {
            return Err("The selected sample changed while loading.".into());
        }
        Ok(sample)
    }

    pub(super) fn from_audio(
        audio: ndms_media::Audio,
        channels: u16,
        encoding: Option<WavEncoding>,
        file: Option<(PathBuf, Signature)>,
    ) -> Result<Self, String> {
        let waveform = Waveform::analyze(&audio).map_err(|error| error.to_string())?;
        Ok(Self::with_waveform(
            audio, waveform, channels, encoding, file,
        ))
    }

    fn with_waveform(
        audio: ndms_media::Audio,
        waveform: Waveform,
        channels: u16,
        encoding: Option<WavEncoding>,
        file: Option<(PathBuf, Signature)>,
    ) -> Self {
        let length = waveform.frame_count * 100 / u64::from(audio.sample_rate);
        let duration = if length < 6000 {
            format!("{}.{:02} s", length / 100, length % 100)
        } else {
            format_clock(length)
        };
        let rate = format!("{:.1}", f64::from(audio.sample_rate) / 1000.);
        let rate = rate.trim_end_matches(".0");
        let depth = match encoding {
            None => "",
            Some(WavEncoding::MsAdpcm | WavEncoding::ImaAdpcm) => "4-bit · ",
            Some(WavEncoding::Pcm8 | WavEncoding::ALaw | WavEncoding::MuLaw) => "8-bit · ",
            Some(WavEncoding::Pcm16) => "16-bit · ",
            Some(WavEncoding::Pcm24) => "24-bit · ",
            Some(WavEncoding::Pcm32) => "32-bit · ",
            Some(WavEncoding::Float32) => "32-bit float · ",
            Some(WavEncoding::Float64) => "64-bit float · ",
        };
        let layout = if channels == 1 { "M" } else { "S" };
        Self {
            metadata: format!("{duration} · {rate}k · {depth}{layout}"),
            file,
            samples: Arc::new(audio.frames),
            rate: audio.sample_rate,
            channels,
            waveform,
        }
    }

    fn window_reader(
        path: PathBuf,
        expected: Signature,
    ) -> impl FnMut(u64, usize) -> Option<Vec<[f32; 2]>> {
        let mut preview = None;
        move |at, count| {
            if signature(&path) != Some(expected) {
                return None;
            }
            if preview.is_none() {
                preview = Some(ndms_import::Preview::open_import(&path).ok()?);
            }
            let frames = preview.as_mut()?.read_frames(at, count).ok()?;
            (signature(&path) == Some(expected)).then_some(frames)
        }
    }

    pub(super) fn start(
        &self,
        playback: &mut Playback,
        fraction: f64,
        preferences: &Preferences,
    ) -> Result<SamplePreview, String> {
        let frames = self.waveform.frame_count;
        let start = (frames as f64 * fraction) as u64;
        if let Some((path, signature)) = &self.file
            && frames > self.samples.len() as u64
        {
            let stream = ndms_io::PreviewStream::new(
                self.samples.clone(),
                frames,
                Self::window_reader(path.clone(), *signature),
            )
            .map_err(|err| err.to_string())?;
            return playback.start_stream_preview(
                stream,
                self.rate,
                start,
                preferences.repeat,
                preferences.gain(),
            );
        }
        playback.start_sample_preview(
            self.samples.clone(),
            self.rate,
            start,
            preferences.repeat,
            preferences.gain(),
        )
    }

    fn duration(&self) -> f64 {
        self.waveform.frame_count as f64 / f64::from(self.rate)
    }
}

impl Player {
    pub(super) fn select(&mut self, source: Option<PathBuf>, auto: bool) {
        *self = Self {
            play_from: (source.is_some() && auto).then_some(0.0),
            source,
            ..Self::default()
        };
    }

    pub(super) fn stop(&mut self) {
        self.voice = None;
        self.play_from = None;
    }

    pub(super) fn shutdown(&mut self, shutdown: &mut crate::shutdown::Shutdown) {
        self.stop();
        if let Some(load) = self.load.take() {
            load.cancelled.store(true, Ordering::Relaxed);
            shutdown.watch("sample preview", move || {
                crate::shutdown::received(&load.result, |error| {
                    error == "Audition cancelled."
                        || *error
                            == std::io::Error::from(std::io::ErrorKind::Interrupted).to_string()
                })
            });
        }
    }

    pub(super) fn suspend(&mut self) {
        self.stop();
        self.load = None;
    }

    /// The selected sample, or what has been read of it.
    fn shown(&self) -> Option<&Sample> {
        self.sample
            .as_ref()
            .or_else(|| self.load.as_ref()?.head.as_ref())
    }

    fn position(&self) -> Option<f64> {
        self.voice
            .as_ref()
            .and_then(SamplePreview::position_seconds)
    }

    fn playing(&self) -> bool {
        self.play_from.is_some() || self.position().is_some()
    }

    pub(super) fn toggle(&mut self) {
        if self.playing() {
            self.stop();
        } else {
            self.play_at(0.0);
        }
    }

    fn play_at(&mut self, fraction: f64) {
        self.error = None;
        if let (Some(sample), Some(source)) = (&self.sample, &self.source)
            && let Some((_, before)) = &sample.file
            && signature(source) != Some(*before)
        {
            self.sample = None;
            self.voice = None;
        }
        if let (Some(sample), Some(voice)) = (self.shown(), &self.voice)
            && voice.seek((sample.waveform.frame_count as f64 * fraction) as u64)
        {
            return;
        }
        self.play_from = Some(fraction);
    }

    pub(super) fn pump(
        &mut self,
        ctx: &Context,
        preferences: &Preferences,
        playback: &mut Playback,
    ) {
        if let Err(error) = self.update(ctx, preferences, playback) {
            self.stop();
            self.error = Some(error);
            ctx.request_repaint();
        }
    }

    fn update(
        &mut self,
        ctx: &Context,
        preferences: &Preferences,
        playback: &mut Playback,
    ) -> Result<(), String> {
        let Some(source) = &self.source else {
            return Ok(());
        };
        if self.sample.is_none() && self.load.is_none() && self.error.is_none() {
            let (sender, result) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancelled = cancelled.clone();
            let (step, progress) = mpsc::channel();
            let source = source.clone();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("ndms-sample-preview".into())
                .spawn(move || {
                    if sender
                        .send(Sample::load(source, &worker_cancelled, |progress| {
                            let _ = step.send(progress);
                            ctx.request_repaint();
                        }))
                        .is_ok()
                    {
                        ctx.request_repaint();
                    }
                })
                .map_err(|error| error.to_string())?;
            self.load = Some(Load {
                head: None,
                progress,
                result,
                cancelled,
            });
        }
        if let Some(load) = &mut self.load {
            for progress in load.progress.try_iter() {
                match progress {
                    Progress::Head(head) => load.head = Some(*head),
                    Progress::Waveform(waveform) => {
                        if let Some(head) = &mut load.head {
                            head.waveform = waveform;
                        }
                    }
                }
            }
            match load.result.try_recv() {
                Ok(sample) => {
                    self.load = None;
                    self.sample = Some(sample?);
                    ctx.request_repaint();
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.load = None;
                    return Err("Sample preview worker stopped.".into());
                }
            }
        }
        if let Some(fraction) = self.play_from
            && let Some(sample) = self.shown()
        {
            let voice = sample.start(playback, fraction, preferences);
            self.play_from = None;
            self.voice = Some(voice?);
        }
        if self.voice.as_ref().is_some_and(SamplePreview::read_failed) {
            self.load = None;
            self.sample = None;
            return Err("The selected sample changed or could not be read.".into());
        }
        if self.position().is_some() {
            if !playback.browser_preview_output_available() {
                return Err("The audio output disconnected.".into());
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        } else {
            self.voice = None;
        }
        Ok(())
    }

    /// The name, with as many facts about the sample beside it as fit whole
    /// (PreviewPlayer.cs:643-654).
    pub(super) fn show_name(&self, ui: &mut Ui, name: &str) -> egui::Response {
        let name = theme::strong(name, 13.0);
        let room = ui.available_width()
            - text_width(ui, name.clone(), TextStyle::Body)
            - ui.spacing().item_spacing.x;
        let facts = self.shown().and_then(|sample| {
            let short = |parts: usize| {
                let (end, _) = sample.metadata.match_indices(" · ").nth(parts - 1)?;
                Some(&sample.metadata[..end])
            };
            [Some(sample.metadata.as_str()), short(2), short(1)]
                .into_iter()
                .flatten()
                // PreviewPlayer.cs:137.
                .map(|facts| theme::secondary(facts).color(theme::role("TextTertiary")))
                .find(|facts| text_width(ui, facts.clone(), TextStyle::Body) <= room)
        });
        let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(row, layout, |ui| {
            if let Some(facts) = facts {
                ui.label(facts);
            }
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.with_layout(layout, |ui| ui.add(egui::Label::new(name).truncate()))
                .inner
        })
        .inner
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        preferences: &mut Preferences,
        spectrum: Option<&mut bool>,
    ) -> bool {
        let tr = &Translation::shared(ui.ctx());
        if let (Some(spectrum), Some(sample)) = (spectrum.as_deref(), self.shown())
            && let Some(fraction) =
                waveform(ui, sample, self.position(), *spectrum, self.voice.as_ref())
        {
            self.play_at(fraction);
        }
        let mut dirty = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.spacing_mut().button_padding.x = 4.;
            let label = if self.playing() {
                tr.text("Stop")
            } else {
                tr.text("Play")
            };
            if ui.add(theme::quiet_button(label)).clicked() {
                self.toggle();
            }
            let now = match self.shown() {
                Some(_) => clock(self.position().unwrap_or(0.)),
                None if self.error.is_none() => tr.text("Loading…").to_owned(),
                None => "—".into(),
            };
            let total = self.shown().map_or_else(String::new, |sample| {
                let hundredths = sample.waveform.frame_count * 100 / u64::from(sample.rate);
                format!(" / {}", format_clock(hundredths))
            });
            let fit = Fit::new(ui, &now, &total, spectrum.is_some());
            if fit.time() {
                let total = if fit.total() { total } else { String::new() };
                ui.label(theme::secondary(now + &total));
            }
            dirty |= auto_button(
                ui,
                &mut preferences.auto,
                tr.text("Play when selecting a sample"),
                fit,
            );
            dirty |= preferences.controls(ui, self.voice.as_ref(), spectrum, fit);
        });
        if let Some(error) = &self.error {
            ui.label(theme::secondary(error).color(theme::role("Warning")));
        }
        dirty
    }
}

fn clock(seconds: f64) -> String {
    format_clock((seconds * 100.0) as u64)
}

fn format_clock(centiseconds: u64) -> String {
    if centiseconds < 6000 {
        return format!("{:02}.{:02}", centiseconds / 100, centiseconds % 100);
    }
    format!(
        "{}:{:02}.{:02}",
        centiseconds / 6000,
        centiseconds / 100 % 60,
        centiseconds % 100
    )
}

pub(super) fn waveform(
    ui: &mut Ui,
    sample: &Sample,
    position: Option<f64>,
    spectrum: bool,
    voice: Option<&SamplePreview>,
) -> Option<f64> {
    let tr = &Translation::shared(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
    let painter = ui.painter_at(rect);
    // PreviewPlayer.cs:1055-1135.
    painter.rect_filled(rect, 4.0, theme::role("BgSunken"));
    let plot = rect.shrink2(vec2(4.0, 3.0));
    if !plot.is_positive() {
        return None;
    }
    let progress = (position.unwrap_or_default() / sample.duration()).clamp(0.0, 1.0) as f32;
    let cursor = plot.left() + plot.width() * progress;
    let fraction = |x: f32| f64::from(((x - plot.left()) / plot.width()).clamp(0.0, 1.0));
    let hover = response
        .hover_pos()
        .map(|point| point.x.clamp(plot.left(), plot.right()));
    if spectrum {
        super::spectrum::draw(ui, plot, voice);
        if position.is_some() {
            painter.hline(
                plot.left()..=cursor,
                plot.bottom(),
                Stroke::new(1.5, theme::role("Accent")),
            );
        }
    } else {
        let solid = theme::waveform_style() == theme::WaveformStyle::Solid;
        let pitch = if solid { 1.0 } else { 3.0 };
        let limit = (plot.width() / pitch).max(1.0) as usize;
        let level = sample
            .waveform
            .levels
            .iter()
            // The columns of the whole file, however much of it has been read.
            .find(|level| {
                let columns = sample.waveform.frame_count.div_ceil(level.frames_per_peak);
                columns <= limit as u64
            });
        let channel_height = plot.height() / f32::from(sample.channels);
        let played = theme::role("Accent");
        let ahead = theme::role("TextSecondary");
        let rest = theme::role(if position.is_some() {
            "TextMuted"
        } else {
            "TextFaint"
        });
        for channel in 0..usize::from(sample.channels) {
            let middle = plot.top() + channel_height * (channel as f32 + 0.5);
            painter.hline(
                plot.x_range(),
                middle,
                Stroke::new(0.5, theme::role("GridBeat")),
            );
            // Nothing of a long file has been read yet.
            let Some(level) = level else { continue };
            for (index, peak) in level.peaks.iter().enumerate() {
                let start = level.frames_per_peak * index as u64;
                let end = (start + level.frames_per_peak).min(sample.waveform.frame_count);
                let x = |frame| {
                    plot.left() + plot.width() * frame as f32 / sample.waveform.frame_count as f32
                };
                let center = (x(start) + x(end)) * 0.5;
                let ink = if position.is_some() && center <= cursor {
                    played
                } else if hover.is_some_and(|x| center <= x) {
                    ahead
                } else {
                    rest
                };
                let top = middle - peak.max[channel].clamp(-1.0, 1.0) * channel_height * 0.5;
                let bottom = middle - peak.min[channel].clamp(-1.0, 1.0) * channel_height * 0.5;
                if solid {
                    painter.rect_filled(
                        Rect::from_min_max(
                            pos2(x(start), top),
                            pos2(x(end), bottom.max(top + 0.5)),
                        ),
                        0.0,
                        ink,
                    );
                } else {
                    painter.line_segment(
                        [pos2(center, top), pos2(center, bottom.max(top + 0.5))],
                        Stroke::new(1.0, ink),
                    );
                }
            }
        }
        if position.is_some() {
            painter.vline(
                cursor,
                plot.y_range(),
                Stroke::new(1.0, theme::role("AccentBright")),
            );
        }
    }
    if let Some(x) = hover {
        painter.vline(
            x,
            plot.y_range(),
            Stroke::new(1.0, theme::role("TextTertiary")),
        );
        response
            .clone()
            .on_hover_text(clock(sample.duration() * fraction(x)));
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            if spectrum {
                tr.text("Preview spectrum")
            } else {
                tr.text("Sample waveform")
            },
        )
    });
    response
        .clicked()
        .then(|| fraction(response.interact_pointer_pos().map_or(plot.left(), |p| p.x)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{CentralPanel, Event, Modifiers, PointerButton, RawInput, Shape};
    use ndms_media::Audio;
    use std::time::Instant;

    const PREVIOUS_PREVIEW_SECONDS: u32 = 6;

    #[test]
    fn midi_selection_renders_the_file_tempo_without_editing_the_project() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path().canonicalize().unwrap();
        let source = dir.join("events.MID");
        // 480 ticks per quarter. At 60 BPM the note begins one second into the preview.
        let track: &[u8] = &[
            0, 0xff, 0x51, 3, 0x0f, 0x42, 0x40, // tempo
            0x83, 0x60, 0x90, 61, 80, // note on at beat 1
            0x81, 0x70, 0x80, 61, 0, // note off at beat 1.5
            0, 0xff, 0x2f, 0, // end
        ];
        let mut bytes = b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk".to_vec();
        bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
        bytes.extend_from_slice(track);
        std::fs::write(&source, &bytes).unwrap();
        let ctx = Context::default();
        let mut browser = super::super::BrowserState::default();
        let mut playback = Playback::default();
        let preferences = Preferences {
            auto: false,
            ..Preferences::default()
        };
        let mut session = ndms_session::ProjectSession::new(ndms_project::ProjectDocument::new());
        let stamp = session.stamp();
        browser.preferences.roots.push(dir.clone());
        browser.preferences.sample_player.auto = false;
        browser.select_sample(Some(source.clone()));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let player = &mut browser.sample_player;
        while player.sample.is_none() {
            player.update(&ctx, &preferences, &mut playback).unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "MIDI preview timed out"
            );
            std::thread::yield_now();
        }
        let sample = player.sample.as_ref().unwrap();
        assert!(!sample.metadata.contains("bit"));
        assert!(
            sample.samples[..48_000]
                .iter()
                .flatten()
                .all(|&value| value == 0.0)
        );
        assert!(
            sample.samples[48_000..54_000]
                .iter()
                .flatten()
                .any(|value| value.abs() > 0.001)
        );
        assert!(
            sample
                .samples
                .iter()
                .flatten()
                .all(|value| value.is_finite())
        );
        assert!(!player.playing());
        browser.pump(&ctx, &mut session, None, 0.).unwrap();
        assert_eq!(session.stamp(), stamp);

        std::fs::write(&source, b"MThd").unwrap();
        assert!(Sample::decode(source.clone(), &AtomicBool::new(false)).is_err());
        std::fs::write(&source, bytes).unwrap();
        assert!(Sample::decode(source, &AtomicBool::new(true)).is_err());
    }

    fn write_sample(sample_rate: u32, seconds: u32) -> (tempfile::TempDir, PathBuf) {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().canonicalize().unwrap().join("試聴.wav");
        let mut frames = vec![[0.0; 2]; (sample_rate * seconds) as usize];
        frames[10] = [0.5, -0.5];
        *frames.last_mut().unwrap() = [-0.75, 0.75];
        Audio {
            sample_rate,
            frames,
        }
        .write_wav(&path)
        .unwrap();
        (scratch, path)
    }

    #[test]
    fn preview_displays_the_wav_encoding_and_truncates_both_duration_readouts() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().canonicalize().unwrap().join("sound.bin");
        let audio = Audio {
            sample_rate: 44_100,
            frames: vec![[0.0; 2]; 44_099],
        };
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let show = |expected: &str| {
            let mut player = Player {
                sample: Some(Sample::decode(path.clone(), &AtomicBool::new(false)).unwrap()),
                ..Default::default()
            };
            let output = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    player.show_name(ui, "sound.bin");
                    player.show(ui, &mut Preferences::default(), None);
                });
            });
            let labels = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(labels.contains(&expected), "{labels:?}");
            assert!(labels.contains(&"00.00 / 00.99"), "{labels:?}");
        };
        audio.write_wav_with_channels(&path, 1).unwrap();
        show("0.99 s · 44.1k · 32-bit float · M");
        std::fs::remove_file(&path).unwrap();
        audio.write_pcm16(&path).unwrap();
        show("0.99 s · 44.1k · 16-bit · S");
        for (tag, depth, impulse, silence, expected) in [
            (1_u16, 8_u16, vec![192], 128, "0.99 s · 44.1k · 8-bit · M"),
            (
                3,
                64,
                0.5_f64.to_le_bytes().to_vec(),
                0,
                "0.99 s · 44.1k · 64-bit float · M",
            ),
        ] {
            let mut data = vec![silence; impulse.len() * 44_098];
            data.extend(impulse);
            crate::browser::tests::write_test_wav(&path, 44_100, 1, tag, depth, &data);
            show(expected);
            let mut preview = ndms_import::Preview::open(&path).unwrap();
            assert_eq!(preview.metadata().frames, Some(44_099));
            assert_eq!(preview.read_frames(44_097, 4).unwrap(), [[0.; 2], [0.5; 2]]);
            assert_eq!(preview.read_frames(0, 1).unwrap(), [[0.; 2]]);
        }
        crate::browser::tests::write_test_wav(&path, 44_100, 1, 7, 8, &[0xff; 44_099]);
        show("0.99 s · 44.1k · 8-bit · M");
        // Nota shows the bits of the header (PreviewPlayer.cs:894-926), four for IMA ADPCM.
        crate::browser::tests::write_test_wav(&path, 44_100, 1, 1, 8, &[0; 87 * 256 + 52]);
        let mut bytes = std::fs::read(&path).unwrap();
        for (offset, value) in [(20, 0x11_u16), (32, 256), (34, 4)] {
            bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();
        show("0.99 s · 44.1k · 4-bit · M");
        assert_eq!(clock(59.9999), "59.99");
        assert_eq!(clock(60.0), "1:00.00");
        assert_eq!(clock(120.019), "2:00.01");
    }

    #[test]
    fn f1769_six_minute_pcm_keeps_the_tail_and_the_original_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().canonicalize().unwrap().join("long.wav");
        let frames = 360 * 48_000;
        let mut pcm = vec![0; frames * 2];
        pcm[..2].copy_from_slice(&8192_i16.to_le_bytes());
        pcm[frames * 2 - 2..].copy_from_slice(&(-16384_i16).to_le_bytes());
        crate::browser::tests::write_test_wav(&source, 48_000, 1, 1, 16, &pcm);
        let mut player = Player::default();
        let mut playback = Playback::default();
        let ctx = Context::default();
        player.select(Some(source.clone()), false);
        let limit = Instant::now() + Duration::from_secs(30);
        while player.sample.is_none() {
            player
                .update(&ctx, &Preferences::default(), &mut playback)
                .unwrap();
            assert!(Instant::now() < limit);
            std::thread::sleep(Duration::from_millis(2));
        }
        let sample = player.sample.as_ref().unwrap();
        assert_eq!(sample.metadata, "6:00.00 · 48k · 16-bit · M");
        assert_eq!(sample.waveform.frame_count, frames as u64);
        let peaks = &sample.waveform.levels[0].peaks;
        assert_eq!(peaks.first().unwrap().max[0], 0.25);
        assert_eq!(peaks.last().unwrap().min[0], -0.5);
        assert!(sample.samples.len() <= 256 * 1024);
        let mut read = Sample::window_reader(source.clone(), signature(&source).unwrap());
        assert_eq!(read(frames as u64 - 2, 2).unwrap(), [[0.; 2], [-0.5; 2]]);
        assert_eq!(read(0, 1).unwrap(), [[0.25; 2]]);
        assert_eq!(&std::fs::read(&source).unwrap()[44..], pcm);
        let mut draw = |events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360., 140.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        player.show(ui, &mut Preferences::default(), Some(&mut false));
                    });
                },
            )
        };
        let output = draw(vec![]);
        let plot = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                // PreviewPlayer.cs:1055.
                Shape::Rect(rect) if rect.fill == theme::role("BgSunken") => {
                    Some(rect.rect.shrink2(vec2(4., 3.)))
                }
                _ => None,
            })
            .unwrap();
        let pos = pos2(plot.right() - 2., plot.center().y);
        let click = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(vec![Event::PointerMoved(pos), click(true)]);
        draw(vec![click(false)]);
        assert!(player.play_from.unwrap() > 0.99);
        assert!(player.playing());
        player.stop();
        assert!(!player.playing());
        std::fs::write(&source, b"replaced").unwrap();
        assert!(read(0, 1).is_none());
    }

    /// `PreviewPlayer.cs` 813-852 at ea4778c2: the facts first, then the waveform bit by bit.
    #[test]
    fn f1769_a_long_file_fills_its_waveform_while_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().canonicalize().unwrap().join("long.wav");
        let pcm = vec![0x10; 60 * 48_000 * 2];
        crate::browser::tests::write_test_wav(&source, 48_000, 1, 1, 16, &pcm);
        let first = std::cell::RefCell::new(None);
        let decoded = Sample::load(source.clone(), &AtomicBool::new(false), |progress| {
            first.borrow_mut().get_or_insert(progress);
        })
        .unwrap();
        let head = first.into_inner().unwrap();
        assert!(matches!(&head, Progress::Head(head) if head.metadata == decoded.metadata));

        let (step, progress) = mpsc::channel();
        let (_worker, result) = mpsc::channel();
        let mut player = Player {
            source: Some(source),
            load: Some(Load {
                head: None,
                progress,
                result,
                cancelled: Arc::default(),
            }),
            ..Default::default()
        };
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut playback = Playback::default();
        // The columns painted, as places in the well from 0 to 1, and the text.
        let mut draw = |player: &mut Player, events: Vec<Event>| {
            player
                .update(&ctx, &Preferences::default(), &mut playback)
                .unwrap();
            let size = Rect::from_min_size(egui::Pos2::ZERO, vec2(420., 140.));
            let raw = RawInput {
                screen_rect: Some(size),
                events,
                ..Default::default()
            };
            let output = ctx.run(raw, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    player.show_name(ui, "long.wav");
                    player.show(ui, &mut Preferences::default(), Some(&mut false));
                });
            });
            let mut well = Rect::NOTHING;
            let mut columns = Vec::new();
            let mut text = String::new();
            for shape in output.shapes {
                match shape.shape {
                    Shape::Rect(rect) if rect.fill == theme::role("BgSunken") => well = rect.rect,
                    Shape::LineSegment { points, .. } if points[0].x == points[1].x => {
                        columns.push((points[0].x - well.left()) / well.width());
                    }
                    Shape::Text(shape) => text += shape.galley.text(),
                    _ => {}
                }
            }
            (columns, text, well)
        };
        let (columns, text, _) = draw(&mut player, vec![]);
        assert!(columns.is_empty() && text.contains("Loading…"), "{text}");
        step.send(head).unwrap();
        let (columns, text, well) = draw(&mut player, vec![]);
        assert!(columns.is_empty(), "{columns:?}");
        for shown in ["1:00.00 · 48k · 16-bit · M", " / 1:00.00"] {
            assert!(text.contains(shown), "{text}");
        }
        // A click plays from its place before any of the waveform is there.
        for pressed in [true, false] {
            let pos = well.center();
            let press = Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            draw(&mut player, vec![Event::PointerMoved(pos), press]);
        }
        assert!((player.play_from.take().unwrap() - 0.5).abs() < 0.02);
        let mut half = decoded.waveform.clone();
        for level in &mut half.levels {
            level.peaks.truncate(level.peaks.len() / 2);
        }
        step.send(Progress::Waveform(half)).unwrap();
        let (columns, ..) = draw(&mut player, vec![]);
        let last = columns.iter().copied().fold(0.0, f32::max);
        assert!(columns.len() > 20 && (0.45..0.55).contains(&last), "{last}");
        assert!(player.sample.is_none());
    }

    #[test]
    fn audition_loads_the_complete_file_and_enforces_the_memory_budget() {
        let seconds = PREVIOUS_PREVIEW_SECONDS + 1;
        let (_scratch, path) = write_sample(8_000, seconds);
        let sample = Sample::decode(path.clone(), &AtomicBool::new(false)).unwrap();
        assert_eq!(sample.duration(), f64::from(seconds));
        assert_eq!(sample.samples.len(), 56_000);
        assert_eq!(sample.samples[10], [0.5, -0.5]);
        assert_eq!(sample.samples[55_999], [-0.75, 0.75]);
        let tail = sample.waveform.levels[0].peaks.last().unwrap();
        assert_eq!(tail.min[0], -0.75);
        assert_eq!(tail.max[1], 0.75);
        assert!(matches!(
            ndms_import::decode_preview(&path, 55_999, || false),
            Err(ndms_import::ImportError::TooLarge)
        ));
        assert!(
            matches!(ndms_import::decode_preview(&path, 56_000, || true),
            Err(ndms_import::ImportError::Io(error)) if error.kind() == std::io::ErrorKind::Interrupted)
        );
    }

    #[test]
    #[ignore = "measure selection to the first computed PCM block in release mode, excluding the output device"]
    fn audition_first_block_latency() {
        let (_scratch, path) = write_sample(48_000, PREVIOUS_PREVIEW_SECONDS);
        let mut trials = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            let ctx = Context::default();
            let mut player = Player::default();
            let mut playback = Playback::default();
            let preferences = Preferences::default();
            player.select(Some(path.clone()), false);
            while player.sample.is_none() {
                player.pump(&ctx, &preferences, &mut playback);
                assert!(player.error.is_none());
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::yield_now();
            }
            let block = &player.sample.as_ref().unwrap().samples[..128];
            trials.push(start.elapsed());
            assert!(block.iter().any(|[l, r]| *l > 0.001 && *r < -0.001));
        }
        trials.sort_unstable();
        eprintln!(
            "audition selection to PCM p95 {:?}, max {:?}",
            trials[18], trials[19]
        );
        assert!(trials[19] < Duration::from_millis(300));
    }

    #[test]
    fn waveform_draws_the_cursor_at_its_time_and_seeks_on_click() {
        let (_scratch, path) = write_sample(8_000, 2);
        let sample = Sample::decode(path, &AtomicBool::new(false)).unwrap();
        let ctx = Context::default();
        let mut hit = None;
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(280.0, 100.0))),
                    events,
                    ..RawInput::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        if let Some(fraction) = waveform(ui, &sample, Some(0.5), false, None) {
                            hit = Some(fraction);
                        }
                    });
                },
            )
        };
        let output = frame(vec![]);
        let well = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                // PreviewPlayer.cs:1055.
                Shape::Rect(rect) if rect.fill == theme::role("BgSunken") => Some(rect.rect),
                _ => None,
            })
            .expect("sample well");
        let plot = well.shrink2(vec2(4.0, 3.0));
        let cursor_x = plot.left() + plot.width() * 0.25;
        // PreviewPlayer.cs:1129.
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::LineSegment { points, stroke }
            if *points == [pos2(cursor_x, plot.top()), pos2(cursor_x, plot.bottom())]
                && stroke.color == theme::role("AccentBright"))));
        // PreviewPlayer.cs:1120.
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::LineSegment { points, stroke }
            if points[0].y < points[1].y && stroke.color == theme::role("Accent"))));
        let point = pos2(plot.left() + plot.width() * 0.75, plot.center().y);
        let click = |pressed| Event::PointerButton {
            pos: point,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(point), click(true)]);
        frame(vec![click(false)]);
        assert_eq!(hit, Some(0.75));
    }

    #[test]
    fn selection_respects_auto_and_stopping_cancels_queued_playback() {
        let (_scratch, path) = write_sample(8_000, 1);
        let ctx = Context::default();
        let mut playback = Playback::default();
        let preferences = Preferences::default();
        let mut player = Player::default();
        player.select(Some(path.clone()), preferences.auto);
        assert!(player.playing());
        player.stop();
        assert!(!player.playing());
        player.select(Some(path.clone()), false);
        let deadline = Instant::now() + Duration::from_secs(3);
        while player.sample.is_none() {
            player.pump(&ctx, &preferences, &mut playback);
            assert!(!player.playing());
            assert!(player.error.is_none());
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        player.toggle();
        player.pump(&ctx, &preferences, &mut playback);
        assert!(!player.playing());
        assert_eq!(
            player.error.as_deref(),
            Some("Connect an audio output to hear sample previews.")
        );
        player.select(Some(path), true);
        player.pump(&ctx, &preferences, &mut playback);
        player.select(None, true);
        assert!(!player.playing());
        assert!(player.sample.is_none());
    }

    #[test]
    fn leaving_files_for_rename_stops_auto_play_and_refresh_drops_old_pcm() {
        use super::super::{BrowserState, Request, Tab, folders};
        let (_scratch, path) = write_sample(8000, 1);
        let root = path.parent().unwrap().to_owned();
        let ctx = Context::default();
        let mut browser = BrowserState::default();
        browser.preferences.roots.push(root.clone());
        browser.select_sample(Some(path.clone()));
        assert!(browser.sample_player.playing());
        browser
            .folder_action(&ctx, folders::Action::Rename(root))
            .unwrap();
        assert_eq!(browser.tab, Tab::Settings);
        assert!(!browser.sample_player.playing());

        browser.tab = Tab::Files;
        browser.sample_player.sample =
            Some(Sample::decode(path.clone(), &AtomicBool::new(false)).unwrap());
        browser.sample_player.toggle();
        browser.requests.push(Request::Refresh);
        let mut session = ndms_session::ProjectSession::new(ndms_project::ProjectDocument::new());
        browser.pump(&ctx, &mut session, None, 0.).unwrap();
        assert!(!browser.sample_player.playing());
        assert!(browser.sample_player.sample.is_none());
        assert_eq!(browser.sample_player.source.as_ref(), Some(&path));

        std::fs::remove_file(&path).unwrap();
        browser.requests.push(Request::Refresh);
        browser.pump(&ctx, &mut session, None, 0.).unwrap();
        assert!(browser.selected.is_none());
        assert!(browser.sample_player.source.is_none());
    }

    #[test]
    fn f1775_replacing_a_pack_discards_only_its_own_selected_preview() {
        let (_scratch, path) = write_sample(8000, 1);
        let root = path.parent().unwrap().to_owned();
        let pack = root.join("Downloaded/Kit");
        std::fs::create_dir_all(&pack).unwrap();
        let selected = pack.join("hit.wav");
        std::fs::rename(path, &selected).unwrap();
        let ctx = Context::default();
        let mut browser = super::super::BrowserState::default();
        browser.preferences.roots.push(root.clone());
        browser.select_sample(Some(selected.clone()));
        browser.sample_player.sample =
            Some(Sample::decode(selected.clone(), &AtomicBool::new(false)).unwrap());
        std::fs::remove_file(&selected).unwrap();
        Audio {
            sample_rate: 8000,
            frames: vec![[0.25; 2]; 16000],
        }
        .write_wav(&selected)
        .unwrap();
        browser.refresh_sample_packs(&ctx, [root.join("Downloaded/Other")].into());
        assert!(browser.sample_player.sample.is_some() && browser.sample_player.playing());
        browser.refresh_sample_packs(&ctx, [pack.clone()].into());
        assert!(browser.sample_player.sample.is_none());
        assert!(!browser.sample_player.playing());
        assert_eq!(browser.sample_player.source.as_ref(), Some(&selected));
        std::fs::remove_file(&selected).unwrap();
        browser.refresh_sample_packs(&ctx, [pack].into());
        assert!(browser.selected.is_none() && browser.sample_player.source.is_none());
    }

    #[test]
    fn replay_reloads_a_selected_sample_replaced_in_place() {
        let (_scratch, path) = write_sample(8000, 1);
        let mut player = Player::default();
        player.select(Some(path.clone()), false);
        player.sample = Some(Sample::decode(path.clone(), &AtomicBool::new(false)).unwrap());
        player.toggle();
        assert!(player.sample.is_some());
        player.stop();
        std::fs::remove_file(&path).unwrap();
        Audio {
            sample_rate: 8000,
            frames: vec![[0.25; 2]; 16000],
        }
        .write_wav(&path)
        .unwrap();
        player.toggle();
        assert!(player.sample.is_none());
        assert!(player.playing());
        player.stop();
        assert!(player.play_from.is_none());
    }

    /// Nota drops the cheapest part first (PreviewPlayer.cs:633-685).
    #[test]
    fn f1769_a_narrow_player_sheds_its_parts_in_the_order_of_the_original() {
        let (scratch, path) = write_sample(44_100, 1);
        let mut browser = super::super::BrowserState::default();
        browser.configure(Some(scratch.path().into()));
        browser.sample_player.sample =
            Some(Sample::decode(path.clone(), &AtomicBool::new(false)).unwrap());
        let session = ndms_session::ProjectSession::new(ndms_project::ProjectDocument::new());
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut heads: Vec<String> = Vec::new();
        let mut levels: Vec<usize> = Vec::new();
        for width in (100..=520).rev().step_by(2) {
            let mut used = 0.0;
            let output = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let area = ui.allocate_ui(vec2(width as f32, 360.), |ui| {
                        browser.show_sample_details(ui, &session, None, 0., path.clone());
                    });
                    used = area.response.rect.width();
                });
            });
            let texts: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some((text.galley.text(), text.visual_bounding_rect())),
                    _ => None,
                })
                .collect();
            let find = |label: &str| texts.iter().find(|(text, _)| *text == label);
            let head = texts.iter().find(|(text, _)| text.starts_with("1.00 s"));
            let name = find("試聴.wav").expect("the name always stays").1;
            if let Some((_, meta)) = head {
                assert!(meta.left() >= name.right() && meta.top() < name.bottom());
            }
            let head = head.map_or("", |(text, _)| text);
            if heads.last().is_none_or(|last| last != head) {
                heads.push(head.to_owned());
            }
            let shown = [
                find("Auto").is_some(),
                find("00.00 / 01.00").is_some(),
                find("Volume").is_some(),
                find("Loop").is_some(),
                find("00.00 / 01.00").or(find("00.00")).is_some(),
            ];
            let level = shown.iter().take_while(|shown| !**shown).count();
            assert!(
                shown[level..].iter().all(|shown| *shown),
                "{width}: {shown:?}"
            );
            assert!(find("Play").is_some());
            let limit = if width < 130 { 130. } else { width as f32 + 1. };
            assert!(used <= limit, "{used} of {width}: {shown:?}");
            if levels.last() != Some(&level) {
                levels.push(level);
            }
        }
        assert_eq!(levels, [0, 1, 2, 3, 4, 5]);
        assert_eq!(
            heads,
            [
                "1.00 s · 44.1k · 32-bit float · S",
                "1.00 s · 44.1k",
                "1.00 s",
            ]
        );
        // The name wins the room.
        let output = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui(vec2(110., 40.), |ui| {
                    let player = &browser.sample_player;
                    player.show_name(ui, "A long recorded take.wav");
                });
            });
        });
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["A long recorded take.wav"]);
    }

    #[test]
    fn narrow_preview_volume_popup_keeps_controls_reachable_and_saves_on_both_tabs() {
        use super::super::BrowserState;
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        let (scratch, path) = write_sample(8_000, 1);
        let mut browser = BrowserState::default();
        browser.configure(Some(scratch.path().into()));
        browser.sample_player.sample =
            Some(Sample::decode(path.clone(), &AtomicBool::new(false)).unwrap());
        let mut session = ndms_session::ProjectSession::new(ndms_project::ProjectDocument::new());
        let stamp = session.stamp();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        for (files, width, value) in [(true, 110., 0.25), (false, 186., 0.5)] {
            let mut draw = |events| {
                let frame = ctx.run(
                    RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        CentralPanel::default().show(ctx, |ui| {
                            ui.add_space(180.);
                            ui.allocate_ui(vec2(width, 360.), |ui| {
                                if files {
                                    browser.show_sample_details(
                                        ui,
                                        &session,
                                        None,
                                        0.,
                                        path.clone(),
                                    );
                                } else {
                                    browser.show_preset_preview(ui, stamp.generation, false);
                                }
                            });
                        });
                    },
                );
                browser.pump(&ctx, &mut session, None, 0.).unwrap();
                frame.platform_output.accesskit_update.unwrap().nodes
            };
            let nodes = draw(vec![]);
            let bounds = |label: &str| {
                nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(label))
                    .unwrap_or_else(|| panic!("missing {label} at {width}"))
                    .1
                    .bounds()
                    .unwrap()
            };
            let speaker = bounds("Preview volume");
            let play = bounds(if files { "Play" } else { "Play preview" });
            assert!(speaker.x1 - play.x0 <= f64::from(width));
            assert!(speaker.y0 < play.y1 && bounds("Auto preview").y0 < play.y1);
            assert!(!nodes.iter().any(|(_, node)| node.role() == Role::Slider));
            let pos = pos2(
                ((speaker.x0 + speaker.x1) * 0.5) as f32,
                ((speaker.y0 + speaker.y1) * 0.5) as f32,
            );
            let click = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            draw(vec![Event::PointerMoved(pos), click(true)]);
            draw(vec![click(false)]);
            let popup = draw(vec![]);
            let (slider, node) = popup
                .iter()
                .find(|(_, n)| n.role() == Role::Slider)
                .expect("volume fader");
            assert!(node.bounds().unwrap().width() >= 110.);
            assert!(
                node.bounds().unwrap().y1 <= speaker.y0,
                "fader {:?} should open above speaker {speaker:?}",
                node.bounds()
            );
            for label in ["Loop", "WAVE"] {
                assert!(
                    popup.iter().any(|(_, node)| node.label() == Some(label)),
                    "lost {label}"
                );
            }
            draw(vec![Event::AccessKitActionRequest(ActionRequest {
                target: *slider,
                action: Action::SetValue,
                data: Some(ActionData::NumericValue(value)),
            })]);
            draw(vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            assert!(
                !draw(vec![])
                    .iter()
                    .any(|(_, node)| node.role() == Role::Slider)
            );
            let mut reopened = BrowserState::default();
            reopened.configure(Some(scratch.path().into()));
            assert_eq!(reopened.preferences.sample_player.volume(), value as f32);
            assert_eq!(session.stamp(), stamp);
        }
    }

    #[test]
    fn preview_controls_share_loop_volume_and_view_but_keep_auto_separate() {
        use super::super::BrowserState;
        use egui::accesskit::{Action, ActionRequest};
        let (scratch, path) = write_sample(8_000, 1);
        let mut browser = BrowserState::default();
        browser.configure(Some(scratch.path().into()));
        let mut session = ndms_session::ProjectSession::new(ndms_project::ProjectDocument::new());
        let stamp = session.stamp();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut draw = |files: bool, events| {
            let output = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        if files {
                            browser.show_sample_details(ui, &session, None, 0., path.clone());
                        } else {
                            browser.show_preset_preview(ui, stamp.generation, false);
                        }
                    });
                },
            );
            browser.pump(&ctx, &mut session, None, 0.).unwrap();
            output.platform_output.accesskit_update.unwrap().nodes
        };
        let mut preset = draw(false, vec![]);
        for label in ["Loop", "WAVE"] {
            let target = preset
                .iter()
                .find(|(_, n)| n.label() == Some(label) && n.supports_action(Action::Click))
                .unwrap_or_else(|| panic!("Missing {label}"))
                .0;
            preset = draw(
                false,
                vec![Event::AccessKitActionRequest(ActionRequest {
                    target,
                    action: Action::Click,
                    data: None,
                })],
            );
        }
        let volume = preset
            .iter()
            .find(|(_, n)| n.role() == egui::accesskit::Role::Slider)
            .expect("preview volume")
            .0;
        draw(
            false,
            vec![Event::AccessKitActionRequest(ActionRequest {
                target: volume,
                action: Action::SetValue,
                data: Some(egui::accesskit::ActionData::NumericValue(0.25)),
            })],
        );
        let files = draw(true, vec![]);
        assert!(files.iter().any(|(_, n)| n.label() == Some("SPEC")));
        assert!(
            files
                .iter()
                .any(|(_, n)| n.role() == egui::accesskit::Role::Slider
                    && n.numeric_value() == Some(0.25))
        );
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo() && !session.can_redo());
        let mut reopened = BrowserState::default();
        reopened.configure(Some(scratch.path().into()));
        let prefs = reopened.preferences;
        assert!(prefs.sample_player.repeat && prefs.preset_preview.spectrum);
        assert!(prefs.sample_player.auto && !prefs.preset_preview.auto);
        assert_eq!(prefs.sample_player.gain(), 0.0625);
    }

    #[test]
    fn spectrum_shows_decade_labels_and_clicks_seek_at_the_displayed_time() {
        let ctx = Context::default();
        let sample = Sample::from_audio(
            Audio {
                sample_rate: 8_000,
                frames: vec![[0.0; 2]; 8_000],
            },
            2,
            None,
            None,
        )
        .unwrap();
        let draw = |position, events| {
            let mut seek = None;
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(280., 100.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        seek = waveform(ui, &sample, position, true, None);
                    });
                },
            );
            (output, seek)
        };
        let (idle, _) = draw(None, vec![]);
        assert!(idle.shapes.iter().any(
            |s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Play to see the spectrum")
        ));
        for label in ["100", "1k", "10k"] {
            assert!(
                idle.shapes
                    .iter()
                    .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label)),
                "missing spectrum axis {label}"
            );
        }
        let progress = draw(Some(0.5), vec![]).0;
        // PreviewPlayer.cs:1098.
        assert!(progress.shapes.iter().any(|s| matches!(&s.shape, Shape::LineSegment{ points,stroke } if stroke.color == theme::role("Accent") && (points[1].x - 140.).abs()<0.1)));
        let click = |pressed| Event::PointerButton {
            pos: pos2(140., 25.),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(
            None,
            vec![Event::PointerMoved(pos2(140., 25.)), click(true)],
        );
        assert_eq!(draw(None, vec![click(false)]).1, Some(0.5));
    }

    #[test]
    fn preview_preferences_keep_original_defaults_and_round_trip() {
        let original: super::super::library::Preferences = serde_json::from_str("{}").unwrap();
        assert!(original.sample_player.auto);
        assert!(!original.sample_player.repeat);
        assert_eq!(original.sample_player.volume(), 0.7);
        let mut prefs = original;
        prefs.sample_player.auto = false;
        prefs.sample_player.repeat = true;
        prefs.sample_player.volume = 0.25;
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("browser.json");
        prefs.save(&path).unwrap();
        let prefs = super::super::library::Preferences::load(&path)
            .unwrap()
            .sample_player;
        assert!(!prefs.auto);
        assert!(prefs.repeat);
        assert_eq!(prefs.gain(), 0.0625);
    }

    /// PreviewVolume and its ValueEntry, Nota PreviewPlayer.cs 1174-1224 at ea4778c2.
    #[test]
    fn f2154_alt_click_types_the_preview_level_and_double_click_resets_it() {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut preferences = Preferences {
            volume: 0.7,
            ..Preferences::default()
        };
        let mut time = 0.0;
        let mut draw = |preferences: &mut Preferences, events: Vec<Event>, alt| {
            time += 0.05;
            let mut changed = false;
            let output = ctx.run(
                RawInput {
                    events,
                    time: Some(time),
                    modifiers: if alt { Modifiers::ALT } else { Modifiers::NONE },
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| changed = preferences.volume_slider(ui, None, 64.));
                    });
                },
            );
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            (changed, nodes)
        };
        let rail = {
            let (_, nodes) = draw(&mut preferences, vec![], false);
            let node = nodes
                .iter()
                .find(|(_, node)| node.role() == egui::accesskit::Role::Slider);
            let bounds = node.expect("volume fader").1.bounds().unwrap();
            pos2(
                (bounds.x0 + 10.0) as f32,
                ((bounds.y0 + bounds.y1) * 0.5) as f32,
            )
        };
        let click = |pressed, alt| Event::PointerButton {
            pos: rail,
            button: PointerButton::Primary,
            pressed,
            modifiers: if alt { Modifiers::ALT } else { Modifiers::NONE },
        };
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };

        draw(
            &mut preferences,
            vec![Event::PointerMoved(rail), click(true, true)],
            true,
        );
        draw(&mut preferences, vec![click(false, true)], true);
        assert_eq!(preferences.volume, 0.7);
        let (_, nodes) = draw(&mut preferences, vec![], false);
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.value() == Some("−3.1 dB")),
            "the entry starts at the current level"
        );
        draw(&mut preferences, vec![Event::Text("-6".into())], false);
        draw(&mut preferences, vec![key(egui::Key::Enter)], false);
        draw(&mut preferences, vec![], false);
        assert!((preferences.volume - 0.501_187).abs() < 1e-4);

        draw(&mut preferences, vec![click(true, true)], true);
        draw(&mut preferences, vec![click(false, true)], true);
        draw(&mut preferences, vec![], false);
        draw(&mut preferences, vec![Event::Text("0".into())], false);
        draw(&mut preferences, vec![key(egui::Key::Escape)], false);
        draw(&mut preferences, vec![], false);
        assert!((preferences.volume - 0.501_187).abs() < 1e-4);

        for _ in 0..12 {
            draw(&mut preferences, vec![], false);
        }
        for pressed in [true, false, true, false] {
            draw(&mut preferences, vec![click(pressed, false)], false);
        }
        assert_eq!(preferences.volume, 1.0);
    }
}
