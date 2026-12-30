// SPDX-License-Identifier: AGPL-3.0-only
// Click pattern editor and presets adapted from Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Duration,
};

use eframe::egui::{self, Context, Popup, PopupCloseBehavior, Ui};
use ndms_engine::ClickSounds;
use ndms_media::Audio;
use ndms_realtime::ClickPreview;
use ndms_session::{Command, Stamp};
use ndms_transport::MeterMarker;
use serde::{Deserialize, Serialize};

use crate::{Action, Playback, Workspace, settings::Preferences, theme};

use super::Language;

const MAX_SOUND_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct SoundFile {
    asset: String,
    name: String,
}

pub(crate) type SoundFiles = [Option<SoundFile>; 2];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Preset {
    count: u8,
    accents: u64,
    sounds: Option<SoundFiles>,
}

const FACTORY: &[(&str, &[u8])] = &[
    ("Default", &[]),
    ("4/4 · Common time", &[4]),
    ("3/4 · Waltz", &[3]),
    ("6/8 · 3+3", &[3, 3]),
    ("5/4 · 3+2", &[3, 2]),
    ("7/8 · 2+2+3", &[2, 2, 3]),
    ("7/8 · 3+2+2", &[3, 2, 2]),
    ("9/8 · 3+3+3", &[3, 3, 3]),
    ("12/8 · 3+3+3+3", &[3, 3, 3, 3]),
];

impl Preset {
    fn grouped(groups: &[u8]) -> Self {
        let mut count = 0;
        let mut accents = 0;
        for &group in groups {
            for index in 0..group {
                accents |= if index == 0 { 2 } else { 1 } << (2 * count);
                count += 1;
            }
        }
        Self {
            count,
            accents,
            sounds: None,
        }
    }

    /// `name` with the pattern that a region has while it follows this preset.
    fn named(&self, name: &str) -> Option<(String, [u64; 2])> {
        Some((name.to_owned(), [self.count.into(), self.accents]))
    }

    pub(crate) fn command(&self, bar: u32) -> Command {
        Command::SetClickPattern {
            bar,
            count: self.count,
            accents: self.accents,
        }
    }

    fn edit(&self, stamp: Stamp, bar: u32, actions: &mut Vec<Action>) {
        actions.push(Action::PanelCommands(stamp, vec![self.command(bar)]));
    }
}

#[derive(Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Pattern,
    Sounds,
    Options,
}

#[derive(Default)]
struct Panel {
    target: Option<(u64, MeterMarker)>,
    tab: Tab,
    choose_accent: Option<u8>,
    preset_name: String,
    /// The preset that was picked or saved here, with its clicks and accents.
    preset: Option<(String, [u64; 2])>,
    preview: Option<(u64, ClickPreview)>,
}

type LoadResult = Result<(SoundFiles, ClickSounds), String>;

pub(crate) struct Editor {
    root: Option<PathBuf>,
    panel: Panel,
    loading: Option<mpsc::Receiver<LoadResult>>,
    loaded: Option<SoundFiles>,
    sounds: ClickSounds,
    sound_error: bool,
}

impl Editor {
    pub(crate) fn new(state_root: Option<&Path>) -> Self {
        Self {
            root: state_root.map(|root| root.join("metronome")),
            panel: Panel::default(),
            loading: None,
            loaded: None,
            sounds: ClickSounds::default(),
            sound_error: false,
        }
    }

    pub(crate) fn poll_sounds(
        &mut self,
        ctx: &Context,
        preferences: &mut Preferences,
        playback: &mut Playback,
    ) {
        if let Some(job) = &self.loading {
            match job.try_recv() {
                Ok(Ok((files, sounds))) => {
                    preferences.metronome_sounds = files.clone();
                    self.loaded = Some(files);
                    self.sounds = sounds;
                    playback.set_click_sounds(self.sounds.clone());
                    self.sound_error = false;
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => self.sound_error = true,
                Err(mpsc::TryRecvError::Empty) => return,
            }
            self.loading = None;
        }
        if self.loaded.as_ref() != Some(&preferences.metronome_sounds) {
            let files = preferences.metronome_sounds.clone();
            self.loaded = Some(files.clone());
            if files.iter().all(Option::is_none) {
                self.sounds = ClickSounds::default();
                playback.set_click_sounds(self.sounds.clone());
            } else {
                self.load(ctx, files, None);
            }
        }
    }

    pub(crate) fn load_preset_sounds(&mut self, ctx: &Context, preset: Preset) {
        if let Some(files) = preset.sounds {
            self.load(ctx, files, None);
        }
    }

    fn load(
        &mut self,
        ctx: &Context,
        mut files: SoundFiles,
        change: Option<(usize, Option<PathBuf>)>,
    ) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.loading.is_some() {
            return;
        }
        let (send, receive) = mpsc::sync_channel(1);
        self.loading = Some(receive);
        self.sound_error = false;
        let ctx = ctx.clone();
        let mut sounds = self.sounds.clone();
        std::thread::spawn(move || {
            let result = (|| {
                if let Some((index, path)) = change {
                    if let Some(path) = path {
                        let (file, audio) = store_sound(&root, &path)?;
                        files[index] = Some(file);
                        sounds[index] = Some(Arc::new(audio));
                    } else {
                        files[index] = None;
                        sounds[index] = None;
                    }
                } else {
                    for (index, file) in files.iter().enumerate() {
                        sounds[index] = file
                            .as_ref()
                            .map(|file| {
                                let path = Path::new(&file.asset);
                                if path.file_name().and_then(|name| name.to_str())
                                    != Some(&file.asset)
                                {
                                    return Err("Invalid click sound reference".into());
                                }
                                read_sound(&root.join(path)).map(Arc::new)
                            })
                            .transpose()?;
                    }
                }
                Ok((files, sounds))
            })();
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        workspace: &Workspace,
        playback: &mut Playback,
        settings: &mut crate::settings::Settings,
        // The click itself stays open during a take that allows edits.
        (click_blocked, recording): (bool, Option<&mut crate::record::RecordingState>),
        actions: &mut Vec<Action>,
    ) {
        let blocked = recording.is_none();
        let language = settings.preview().ui_language();
        let translation = settings.preview().translation();
        let preferences = &mut settings.current;
        let tr = |label| translation.text(label);
        let stamp = workspace.session.stamp();
        let (click, options) = transport_buttons(
            ui,
            workspace,
            language,
            preferences,
            (click_blocked, blocked),
        );
        crate::connections::assistant_manual::outline(ui, &click, "ui:transport.metronome");
        if click.clicked() {
            actions.push(Action::ToggleMetronome);
        }
        let popup = Popup::menu(&options).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        let popup_id = popup.get_id();
        if blocked || click.clicked() {
            Popup::close_id(ui.ctx(), popup_id);
        } else if click.secondary_clicked() {
            Popup::open_id(ui.ctx(), popup_id);
        }

        popup.show(|ui| {
            ui.set_min_width(325.0);
            let beat = playback.beat;
            let current = workspace.song.meter.at_beat(beat);
            let (generation, opened) = *self
                .panel
                .target
                .get_or_insert((stamp.generation, current.marker));
            ui.horizontal(|ui| {
                ui.strong(tr("Metronome"));
                ui.label(format!(
                    "{} {} · {}/{}",
                    tr("Bar"),
                    opened.bar + 1,
                    opened.numerator,
                    opened.denominator
                ));
                if ui.button(tr("Close")).clicked() {
                    ui.close();
                }
            });
            let target = workspace.song.meter.at_bar(opened.bar);
            let marker = target.marker;
            if generation != stamp.generation
                || marker.bar != opened.bar
                || (marker.numerator, marker.denominator) != (opened.numerator, opened.denominator)
            {
                Self::set_preview(&mut self.panel, playback, None);
                ui.label(tr("The meter region changed. Reopen the editor."));
                return;
            }

            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.panel.tab, Tab::Pattern, tr("Click pattern"));
                ui.selectable_value(&mut self.panel.tab, Tab::Sounds, tr("Sounds"));
                ui.selectable_value(&mut self.panel.tab, Tab::Options, tr("Options"));
            });
            ui.separator();
            match self.panel.tab {
                Tab::Pattern => {
                    let bpm = workspace.song.tempo.clock_bpm(beat);
                    let preview_available = playback.click_preview_available();
                    if !preview_available || !playback.click_preview_requested() {
                        Self::set_preview(&mut self.panel, playback, None);
                    }
                    let playing_step = if self.panel.preview.is_some() && preview_available {
                        ui.ctx().request_repaint_after(Duration::from_millis(16));
                        playback.click_preview_step()
                    } else if playback.playing && current.marker.bar == marker.bar {
                        let start = workspace
                            .song
                            .meter
                            .beat_at_bar(workspace.song.meter.bar_at_beat(beat));
                        let phase = (beat - start).max(0.0) / marker.beats_per_bar();
                        Some((phase * f64::from(marker.pulses_per_bar())) as u32)
                    } else {
                        None
                    };
                    self.pattern(ui, stamp, marker, playing_step, preferences, actions);
                    let mut preview = self.panel.preview.is_some() && preview_available;
                    ui.horizontal(|ui| {
                        let label = if preview { "Stop preview" } else { "Preview" };
                        if ui
                            .add_enabled(preview_available, theme::quiet_button(tr(label)))
                            .clicked()
                        {
                            preview = !preview;
                        }
                        ui.label(crate::settings::loc_format(
                            "{0} BPM",
                            &[&format!("{bpm:.1}")],
                        ));
                        if ui.button(tr("Reset")).clicked() {
                            self.panel.preset = None;
                            Preset::grouped(&[]).edit(stamp, marker.bar, actions);
                        }
                    });
                    let request = preview.then_some((
                        generation,
                        ClickPreview {
                            beats_per_bar: marker.beats_per_bar(),
                            pulses: marker.pulses_per_bar(),
                            accents: (marker.click_count != 0).then_some(marker.click_accents),
                            bpm,
                        },
                    ));
                    Self::set_preview(&mut self.panel, playback, request);
                }
                Tab::Sounds => {
                    Self::set_preview(&mut self.panel, playback, None);
                    self.sound_panel(ui, preferences, language);
                }
                Tab::Options => {
                    Self::set_preview(&mut self.panel, playback, None);
                    ui.horizontal(|ui| {
                        ui.label(tr("Count-in"));
                        for (bars, label) in
                            [(0, "Off"), (1, "1 bar"), (2, "2 bars"), (4, "4 bars")]
                        {
                            let label = tr(label);
                            let bars_now = &mut preferences.count_in_bars;
                            let response = ui.selectable_value(bars_now, bars, label);
                            let selected = *bars_now == bars;
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::RadioButton,
                                    response.enabled(),
                                    selected,
                                    label,
                                )
                            });
                        }
                    });
                    if let Some(recording) = recording {
                        recording.restore_count_in(preferences);
                    }
                    if let Some(edited) = crate::edit_grid::meter_accent_editor(ui, marker) {
                        actions.push(Action::PanelCommands(
                            stamp,
                            vec![Command::SetGridAccents {
                                bar: marker.bar,
                                count: edited.grid_count,
                                accents: edited.grid_accents,
                            }],
                        ));
                    }
                }
            }
            if self.sound_error {
                ui.colored_label(
                    theme::role("DangerBright"),
                    tr("Could not load the click sound."),
                );
            }
        });
        if !Popup::is_id_open(ui.ctx(), popup_id) {
            Self::set_preview(&mut self.panel, playback, None);
            self.panel = Panel::default();
        }
    }

    fn set_preview(
        panel: &mut Panel,
        playback: &mut Playback,
        request: Option<(u64, ClickPreview)>,
    ) {
        if panel.preview == request {
            return;
        }
        match request {
            Some((generation, pattern)) if playback.click_preview(generation, Some(pattern)) => {
                panel.preview = request;
            }
            _ => {
                playback.click_preview(0, None);
                panel.preview = None;
            }
        }
    }

    fn pattern(
        &mut self,
        ui: &mut Ui,
        stamp: Stamp,
        marker: MeterMarker,
        step: Option<u32>,
        preferences: &mut Preferences,
        actions: &mut Vec<Action>,
    ) {
        let language = preferences.ui_language();
        let tr = |label| language.text(label);
        let original_count = marker.pulses_per_bar().clamp(1, 32) as u8;
        let mut count = original_count;
        let mut accents = if marker.click_count == 0 {
            0x5555_5555_5555_5556
        } else {
            marker.click_accents
        };
        let pattern = [marker.click_count.into(), marker.click_accents];
        let chosen = match &self.panel.preset {
            Some((name, preset)) if *preset == pattern => Some(name.clone()),
            _ if marker.click_count == 0 => Some(tr(FACTORY[0].0).to_owned()),
            _ => None,
        };
        let presets = egui::CollapsingHeader::new(match &chosen {
            Some(name) => name,
            None => tr("Pattern presets"),
        })
        .id_salt("pattern-presets")
        .show(ui, |ui| {
            ui.add_enabled_ui(self.loading.is_none(), |ui| {
                for &(name, groups) in FACTORY {
                    if ui.button(tr(name)).clicked() {
                        let preset = Preset::grouped(groups);
                        self.panel.preset = preset.named(tr(name));
                        preset.edit(stamp, marker.bar, actions);
                    }
                }
                let mut saved: Vec<_> = preferences.metronome_patterns.iter().collect();
                saved.sort_by_cached_key(|(name, _)| name.to_lowercase());
                for (name, preset) in saved {
                    if ui.button(name).clicked() {
                        self.panel.preset = preset.named(name);
                        actions.push(Action::MetronomePreset {
                            stamp,
                            bar: marker.bar,
                            preset: preset.clone(),
                        });
                    }
                }
            });
        });
        presets.header_response.widget_info(|| egui::WidgetInfo {
            current_text_value: chosen.clone(),
            ..egui::WidgetInfo::labeled(
                egui::WidgetType::CollapsingHeader,
                true,
                tr("Pattern presets"),
            )
        });
        ui.horizontal(|ui| {
            ui.label(tr("Clicks per bar"));
            let fewer = ui
                .add_enabled(count > 1, egui::Button::new("−"))
                .on_hover_text(tr("Remove a click"));
            fewer.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    fewer.enabled(),
                    tr("Remove a click"),
                )
            });
            if fewer.clicked() {
                count -= 1;
            }
            ui.add(egui::DragValue::new(&mut count).range(1..=32));
            let more = ui
                .add_enabled(count < 32, egui::Button::new("+"))
                .on_hover_text(tr("Add a click"));
            more.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    more.enabled(),
                    tr("Add a click"),
                )
            });
            if more.clicked() {
                count += 1;
            }
        });
        let initial_accents = accents;
        for row in (0..count).step_by(8) {
            ui.horizontal(|ui| {
                for index in row..(row + 8).min(count) {
                    let offset = index * 2;
                    let level = (accents >> offset) & 3;
                    let label =
                        format!("{} {}: {}", tr("Click"), index + 1, tr(accent_name(level)));
                    let digit = format!("{}", index + 1);
                    // ClickPatternEditor.cs:391.
                    let ink = match level {
                        2 => theme::role("TextHeading"),
                        1 => theme::role("TextPrimary"),
                        _ => theme::role("TextTertiary"),
                    };
                    let button = egui::Button::new(egui::RichText::new(digit).color(ink))
                        .selected(step == Some(u32::from(index)));
                    let response = ui.add_sized([32.0, 30.0], button).on_hover_text(&label);
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::Button,
                            true,
                            step == Some(u32::from(index)),
                            &label,
                        )
                    });
                    if response.clicked() {
                        set_accent(&mut accents, index, if level == 0 { 2 } else { level - 1 });
                    }
                    if response.secondary_clicked() {
                        self.panel.choose_accent = Some(index);
                    }
                }
            });
        }
        if let Some(index) = self.panel.choose_accent.filter(|index| *index < count) {
            ui.horizontal(|ui| {
                ui.label(format!("{} {}", tr("Click"), index + 1));
                for level in [2, 1, 0] {
                    if ui
                        .selectable_label(
                            (accents >> (index * 2)) & 3 == level,
                            tr(accent_name(level)),
                        )
                        .clicked()
                    {
                        set_accent(&mut accents, index, level);
                        self.panel.choose_accent = None;
                    }
                }
            });
        }
        if (count, accents) != (original_count, initial_accents) {
            Preset {
                count,
                accents,
                sounds: None,
            }
            .edit(stamp, marker.bar, actions);
        }
        ui.horizontal(|ui| {
            let preset_name = ui.add(
                egui::TextEdit::singleline(&mut self.panel.preset_name)
                    .hint_text(tr("Preset name"))
                    .char_limit(64)
                    .desired_width(150.0),
            );
            preset_name.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, tr("Preset name"))
            });
            let name = self.panel.preset_name.trim();
            let ready = !name.is_empty() && self.loading.is_none();
            let entered =
                preset_name.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if ui
                .add_enabled(ready, theme::quiet_button(tr("Save preset")))
                .clicked()
                || entered && ready
            {
                let preset = Preset {
                    count,
                    accents,
                    sounds: Some(preferences.metronome_sounds.clone()),
                };
                // A region that follows the project keeps doing so (ClickPatternEditor.cs 154).
                self.panel.preset = Some((name.to_owned(), pattern));
                preferences
                    .metronome_patterns
                    .insert(name.to_owned(), preset);
                self.panel.preset_name.clear();
            }
        });
    }

    fn sound_panel(&mut self, ui: &mut Ui, preferences: &Preferences, language: Language) {
        let tr = |label| language.text(label);
        ui.add_enabled_ui(self.loading.is_none() && self.root.is_some(), |ui| {
            for (index, label) in [(1, "Strong"), (0, "Normal")] {
                let file = &preferences.metronome_sounds[index];
                ui.horizontal(|ui| {
                    ui.label(tr(label));
                    let name = file
                        .as_ref()
                        .map_or(tr("Built-in click"), |file| file.name.as_str());
                    ui.add_sized([100.0, 18.0], egui::Label::new(name).truncate())
                        .on_hover_text(name);
                    if ui.button(tr("Choose…")).clicked()
                        && let Some(path) = crate::chooser::FileDialog::new()
                            .set_title(tr("Choose audio file"))
                            .add_filter(
                                "WAV, AIFF, FLAC, MP3",
                                &["wav", "aif", "aiff", "flac", "mp3"],
                            )
                            .pick_file()
                    {
                        self.load(
                            ui.ctx(),
                            preferences.metronome_sounds.clone(),
                            Some((index, Some(path))),
                        );
                    }
                    if file.is_some() && ui.button(tr("Use the built-in click")).clicked() {
                        self.load(
                            ui.ctx(),
                            preferences.metronome_sounds.clone(),
                            Some((index, None)),
                        );
                    }
                });
            }
        });
        ui.label(tr("A short audio file, up to 2 seconds."));
    }
}

pub(super) fn transport_buttons(
    ui: &mut Ui,
    workspace: &Workspace,
    language: Language,
    preferences: &Preferences,
    (click_blocked, blocked): (bool, bool),
) -> (egui::Response, egui::Response) {
    let tr = |label| language.text(label);
    let enabled = workspace.session.document().manifest()["transport"]["metronomeOn"]
        .as_bool()
        .unwrap_or(false);
    let click = ui
        .add_enabled(
            !click_blocked,
            egui::Button::new(tr("Click")).selected(enabled),
        )
        .on_hover_text(format!(
            "{}  ·  {}",
            tr("Right-click to edit the click pattern"),
            preferences.label(ui.ctx(), crate::settings::Shortcut::Metronome)
        ));
    let options = ui
        .add_enabled(!blocked, theme::quiet_button("▾"))
        .on_hover_text(tr("Metronome settings"));
    options.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, !blocked, tr("Metronome settings"))
    });
    (click, options)
}

fn accent_name(level: u64) -> &'static str {
    match level {
        2 => "Strong",
        1 => "Normal",
        _ => "Muted",
    }
}

fn set_accent(accents: &mut u64, index: u8, level: u64) {
    let offset = index * 2;
    *accents = (*accents & !(3 << offset)) | (level << offset);
}

fn store_sound(root: &Path, source: &Path) -> Result<(SoundFile, Audio), String> {
    let file = File::open(source).map_err(|error| error.to_string())?;
    let info = file.metadata().map_err(|error| error.to_string())?;
    if !info.is_file() || info.len() > MAX_SOUND_BYTES {
        return Err("Invalid click sound file".into());
    }
    fs::create_dir_all(root).map_err(|error| error.to_string())?;
    let mut staged = tempfile::NamedTempFile::new_in(root).map_err(|error| error.to_string())?;
    let copied = io::copy(&mut file.take(MAX_SOUND_BYTES + 1), &mut staged)
        .map_err(|error| error.to_string())?;
    if copied > MAX_SOUND_BYTES {
        return Err("Click sound is too large".into());
    }
    staged.flush().map_err(|error| error.to_string())?;
    let audio = read_sound(staged.path())?;
    let (_, asset) = staged.keep().map_err(|error| error.to_string())?;
    let asset = asset
        .file_name()
        .expect("staged file name")
        .to_string_lossy()
        .into_owned();
    let name = source
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok((SoundFile { asset, name }, audio))
}

fn read_sound(path: &Path) -> Result<Audio, String> {
    let file = fs::metadata(path).map_err(|error| error.to_string())?;
    if !file.is_file() || file.len() > MAX_SOUND_BYTES {
        return Err("Invalid click sound file".into());
    }
    let mut preview = ndms_import::Preview::open_import(path).map_err(|error| error.to_string())?;
    let info = preview.metadata();
    if !(1..=384_000).contains(&info.sample_rate) || !(1..=8).contains(&info.source_channels) {
        return Err("Invalid click sound format".into());
    }
    let max_frames = (2 * info.sample_rate) as usize;
    if info.frames.is_some_and(|frames| frames > max_frames as u64) {
        return Err("Invalid click sound format or duration".into());
    }
    let frames = preview
        .read_frames(0, max_frames + 1)
        .map_err(|error| error.to_string())?;
    if frames.is_empty()
        || frames.len() > max_frames
        || frames.iter().flatten().any(|sample| !sample.is_finite())
    {
        return Err("Invalid click sound format or duration".into());
    }
    Ok(Audio {
        sample_rate: info.sample_rate,
        frames,
    })
}

#[cfg(test)]
mod tests;
