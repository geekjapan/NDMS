// SPDX-License-Identifier: AGPL-3.0-only
// Export range and estimate behavior adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ops::Range;

use eframe::egui::{self, RichText, Ui};
use ndms_export::{ExportFormat, ExportOptions, StemDestination, StemRouting};
use ndms_transport::{MeterMap, TempoMap};

use crate::custom_devices::export::Confirmation;
use crate::settings::Translation;
use crate::theme::{DANGER, primary_button, quiet_button, secondary, strong, text_edit};
use crate::{ExportDraft, Workspace, files};

#[derive(Clone, Copy, PartialEq, Eq)]
enum RangeMode {
    Loop,
    Full,
    Custom,
}

pub(crate) struct ExportForm {
    pub(super) draft: ExportDraft,
    /// An existing file that the mix would replace, until the user agrees.
    pub(super) replacement: Option<Confirmation<()>>,
    new_folder: String,
    has_groups: bool,
    range: RangeMode,
    custom_start: String,
    custom_end: String,
    loop_beats: (f64, f64),
    full_end: f64,
    pub(super) tail_beats: f64,
    meter: MeterMap,
    tempo: TempoMap,
}

impl ExportDraft {
    pub(crate) fn options_at(&self, tempo: &TempoMap) -> ExportOptions {
        let mut options = self.options.clone();
        if let Some(beats) = self.beats {
            // A submitted beat range includes the release. Round its total duration only once.
            let (range, phase) = frame_range(tempo, options.sample_rate, beats);
            options.range = Some(range);
            options.start_phase = phase;
            options.one_bar_tail = false;
        }
        options
    }
}

impl ExportForm {
    pub(crate) fn open(workspace: &Workspace, playback: &crate::playback::Playback) -> Self {
        let mut form = Self::new(workspace);
        if let Some(meter) = super::transport_readouts::Clock::read(workspace, playback).scene_meter
        {
            form.tail_beats = f64::from(meter.numerator);
        }
        form
    }

    pub(crate) fn new(workspace: &Workspace) -> Self {
        let transport = &workspace.session.document().manifest()["transport"];
        let meter = workspace.song.bars.clone();
        let loop_beats = transport["loopStart"]
            .as_f64()
            .zip(transport["loopEnd"].as_f64())
            .filter(|&(start, end)| {
                start.is_finite() && end.is_finite() && start >= 0.0 && end > start
            })
            // MainWindow.Files.cs uses the first 16 beats for an unset loop.
            .unwrap_or((0.0, 16.0));
        Self {
            draft: ExportDraft {
                mode: files::ExportMode::Mix,
                options: ExportOptions {
                    format: ExportFormat::Wav24,
                    one_bar_tail: true,
                    stem_destination: StemDestination::ExistingFolder,
                    ..Default::default()
                },
                beats: None,
                stems_folder: String::new(),
            },
            replacement: None,
            new_folder: format!("{} stems", workspace.title()),
            has_groups: crate::song::array(&workspace.session.document().manifest()["tracks"])
                .iter()
                .any(|track| track["type"] == 3),
            range: RangeMode::Loop,
            custom_start: position_text(&meter, loop_beats.0),
            custom_end: position_text(&meter, loop_beats.1),
            loop_beats,
            // Playback duration also includes the renderer's estimated effect tails.
            full_end: workspace.song.end_beat,
            // ExportWindow snapshots the transport numerator when the dialog opens.
            tail_beats: transport["timeSigNumerator"]
                .as_i64()
                .unwrap_or(4)
                .clamp(1, 32) as f64,
            meter,
            tempo: workspace.song.tempo.clone(),
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, translation: &Translation) -> Option<bool> {
        let draft = &mut self.draft;
        let tr = |s: &'static str| translation.text(s);
        let label = |english: &'static str, japanese: &'static str| {
            if translation.uses_japanese() {
                japanese
            } else {
                tr(english)
            }
        };
        let formats = [
            (ExportFormat::WavF32, "WAV 32-bit float"),
            (ExportFormat::Wav24, "WAV 24-bit PCM"),
            (ExportFormat::Wav16, "WAV 16-bit PCM"),
            (ExportFormat::Flac24, "FLAC 24-bit"),
            (ExportFormat::Flac16, "FLAC 16-bit"),
            (ExportFormat::Mp3, "MP3"),
        ];
        ui.set_width(438.0);
        ui.label(strong(tr("Export audio"), 21.0));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut draft.mode, files::ExportMode::Mix, tr("Stereo mix"));
            ui.selectable_value(&mut draft.mode, files::ExportMode::Stems, tr("Track stems"));
        });
        ui.separator();
        let options = &mut draft.options;
        let format = formats
            .iter()
            .find(|(format, _)| *format == options.format)
            .map_or("WAV 24-bit PCM", |(_, label)| *label);
        egui::Grid::new("export-settings")
            .num_columns(2)
            .spacing([16.0, 9.0])
            .show(ui, |ui| {
                ui.label(secondary(tr("Format")));
                egui::ComboBox::from_id_salt("export-format")
                    .selected_text(format)
                    .width(208.0)
                    .show_ui(ui, |ui| {
                        for (value, label) in formats {
                            if ui
                                .selectable_value(&mut options.format, value, label)
                                .clicked()
                            {
                                ui.close();
                            }
                        }
                    });
                ui.end_row();
                let mp3 = options.format == ExportFormat::Mp3;
                let rates: &[u32] = if mp3 {
                    &[44_100, 48_000]
                } else {
                    &[44_100, 48_000, 88_200, 96_000]
                };
                if !rates.contains(&options.sample_rate) {
                    options.sample_rate = 48_000;
                }
                ui.label(secondary(tr("Sample rate")));
                egui::ComboBox::from_id_salt("export-rate")
                    .selected_text(format!("{} Hz", options.sample_rate))
                    .width(124.0)
                    .show_ui(ui, |ui| {
                        for &rate in rates {
                            if ui
                                .selectable_value(
                                    &mut options.sample_rate,
                                    rate,
                                    format!("{rate} Hz"),
                                )
                                .clicked()
                            {
                                ui.close();
                            }
                        }
                    });
                ui.end_row();
                if mp3 {
                    ui.label(secondary(tr("Bitrate")));
                    egui::ComboBox::from_id_salt("export-bitrate")
                        .selected_text(format!("{} kbps", options.mp3_bitrate_kbps))
                        .width(124.0)
                        .show_ui(ui, |ui| {
                            for rate in [128, 192, 256, 320] {
                                if ui
                                    .selectable_value(
                                        &mut options.mp3_bitrate_kbps,
                                        rate,
                                        format!("{rate} kbps"),
                                    )
                                    .clicked()
                                {
                                    ui.close();
                                }
                            }
                        });
                    ui.end_row();
                }
                if draft.mode == files::ExportMode::Stems {
                    ui.label(secondary(label("Folder", "保存先")));
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut options.stem_destination,
                            StemDestination::ExistingFolder,
                            label("Selected folder", "選択したフォルダー"),
                        );
                        ui.selectable_value(
                            &mut options.stem_destination,
                            StemDestination::NewFolder,
                            label("New subfolder", "新規サブフォルダー"),
                        );
                    });
                    ui.end_row();
                    if options.stem_destination == StemDestination::NewFolder {
                        let name = ui.label(secondary(tr("New folder name")));
                        text_edit(
                            ui,
                            egui::TextEdit::singleline(&mut self.new_folder).desired_width(208.0),
                        )
                        .labelled_by(name.id);
                        ui.end_row();
                    }
                    if self.has_groups {
                        ui.label(secondary(label("Group routing", "グループ経路")));
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut options.stem_routing,
                                StemRouting::Nota,
                                "Nota 0.64.1",
                            );
                            ui.selectable_value(
                                &mut options.stem_routing,
                                StemRouting::GroupMix,
                                label("Include members", "メンバーを含める"),
                            );
                        });
                        ui.end_row();
                    }
                }
                ui.label(secondary(tr("Range")));
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.range, RangeMode::Loop, tr("Loop"));
                    ui.selectable_value(&mut self.range, RangeMode::Full, tr("Full song"));
                    ui.selectable_value(&mut self.range, RangeMode::Custom, tr("Custom"));
                });
                ui.end_row();
                if self.range == RangeMode::Custom {
                    for (title, value) in [
                        ("Start", &mut self.custom_start),
                        ("End", &mut self.custom_end),
                    ] {
                        let label = ui.label(secondary(tr(title)));
                        text_edit(
                            ui,
                            egui::TextEdit::singleline(value)
                                .hint_text("bar.beat")
                                .desired_width(124.0),
                        )
                        .labelled_by(label.id);
                        ui.end_row();
                    }
                }
            });
        if draft.mode == files::ExportMode::Stems
            && self.has_groups
            && options.stem_routing == StemRouting::Nota
        {
            ui.label(secondary(label(
                "Nota mutes groups and members in separate passes. Both can be silent.",
                "Nota はグループとメンバーを交互にミュートするため、両方とも無音になることがあります。",
            )));
        }
        ui.separator();
        ui.checkbox(&mut options.normalize, tr("Normalize to −1 dBTP"));
        ui.checkbox(&mut options.one_bar_tail, tr("Add a one-bar tail"));
        if matches!(options.format, ExportFormat::Wav16 | ExportFormat::Flac16) {
            ui.checkbox(&mut options.dither, tr("Apply TPDF dither"));
        } else {
            options.dither = false;
        }
        let beats = match self.range {
            RangeMode::Loop => Some(self.loop_beats),
            RangeMode::Full => Some((0.0, self.full_end)),
            RangeMode::Custom => parse_position(&self.meter, &self.custom_start)
                .zip(parse_position(&self.meter, &self.custom_end)),
        };
        if self.range == RangeMode::Custom {
            ui.label(secondary(tr(
                "Use one-based bar.beat.sixteenth. Add a fraction to the sixteenth for finer positions. The end is excluded.",
            )));
        }
        let rate = options.sample_rate;
        let output_beats = if let Some((start, end)) = beats
            && end > start
        {
            let (frames, _) = frame_range(&self.tempo, rate, (start, end));
            let seconds = frames.end.saturating_sub(frames.start) as f64 / f64::from(rate);
            ui.label(secondary(format!(
                "{} → {} · {seconds:.1} s",
                position_text(&self.meter, start),
                position_text(&self.meter, end),
            )));
            let end = if options.one_bar_tail {
                end + self.tail_beats
            } else {
                end
            };
            let (output, _) = frame_range(&self.tempo, rate, (start, end));
            let frames = output.end - output.start;
            let seconds = frames as f64 / f64::from(rate);
            let megabytes = estimated_bytes(options, frames) / 1_000_000.0;
            let file_label = if draft.mode == files::ExportMode::Stems {
                tr("one file per track")
            } else {
                tr("one file")
            };
            ui.label(secondary(format!(
                "{} · {seconds:.1} s · ≈ {megabytes:.2} MB · {file_label}",
                tr("Estimated output"),
            )));
            Some((start, end))
        } else {
            let error = if beats.is_none() {
                tr("Enter a valid bar and beat.")
            } else {
                tr("End must be after start.")
            };
            ui.label(RichText::new(error).color(DANGER));
            None
        };
        let create_folder = draft.mode == files::ExportMode::Stems
            && options.stem_destination == StemDestination::NewFolder;
        let valid_name = !create_folder || files::valid_folder_name(&self.new_folder);
        ui.add_space(7.0);
        ui.horizontal(|ui| {
            if ui.add(quiet_button(tr("Cancel"))).clicked() {
                Some(false)
            } else if ui
                .add_enabled(
                    output_beats.is_some() && valid_name,
                    primary_button(tr("Choose destination…")),
                )
                .on_disabled_hover_text(tr("Enter a valid range and folder name."))
                .clicked()
            {
                draft.beats = output_beats;
                draft.stems_folder = if create_folder {
                    self.new_folder.clone()
                } else {
                    String::new()
                };
                Some(true)
            } else {
                None
            }
        })
        .inner
    }
}

/// The frames of a beat range and the distance from the first one to the song position there.
fn frame_range(tempo: &TempoMap, rate: u32, (start, end): (f64, f64)) -> (Range<u64>, f64) {
    let mut tempo = tempo.clone();
    tempo.prepare_playback();
    let sample = tempo.playback_sample_at(start, f64::from(rate));
    let first = sample.round();
    // AudioExporter.FramesFor rounds the duration once, independently of the seek.
    let seconds = |beat| tempo.playback_sample_at(beat, 1.0);
    let frames = ((seconds(end) - seconds(start)) * f64::from(rate)).ceil() as u64;
    let start = first as u64;
    (start..start.saturating_add(frames), sample - first)
}

fn position_text(meter: &MeterMap, position: f64) -> String {
    let bar = meter.bar_at_beat(position);
    let marker = meter.at_bar(bar).marker;
    let width = 4.0 / f64::from(marker.denominator);
    let in_bar = (position - meter.beat_at_bar(bar)).max(0.0);
    let beat = ((in_bar / width) as u32).min(marker.numerator - 1);
    let sixteenths = (in_bar - f64::from(beat) * width).max(0.0) * 4.0;
    let whole = sixteenths.floor();
    let fraction = sixteenths - whole;
    let position = format!(
        "{}.{}.{}",
        u64::from(bar) + 1,
        beat + 1,
        (whole as u64).saturating_add(1),
    );
    if fraction == 0.0 {
        position
    } else {
        format!("{position}{}", fraction.to_string().trim_start_matches('0'))
    }
}

fn parse_position(meter: &MeterMap, value: &str) -> Option<f64> {
    fn zero_based(value: &str) -> Option<u32> {
        if !value.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        value.parse::<u32>().ok()?.checked_sub(1)
    }

    let mut parts = value.trim().split('.');
    let bar = zero_based(parts.next()?)?;
    let beat = zero_based(parts.next().unwrap_or("1"))?;
    let whole = zero_based(parts.next().unwrap_or("1"))?;
    let fraction = if let Some(digits) = parts.next() {
        if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        format!("0.{digits}").parse::<f64>().ok()?
    } else {
        0.0
    };
    if parts.next().is_some() {
        return None;
    }
    let sub = (f64::from(whole) + fraction) / 4.0;
    let marker = meter.at_bar(bar).marker;
    let width = 4.0 / f64::from(marker.denominator);
    let position = meter.beat_at_bar(bar) + f64::from(beat) * width + sub;
    (beat < marker.numerator && (0.0..width).contains(&sub) && position <= 1.0e9 - 1.0)
        .then_some(position)
}

fn estimated_bytes(options: &ExportOptions, frames: u64) -> f64 {
    let frames = frames as f64;
    match options.format {
        ExportFormat::F32le | ExportFormat::WavF32 => frames * 8.0,
        ExportFormat::Wav24 => frames * 6.0,
        ExportFormat::Wav16 => frames * 4.0,
        ExportFormat::Flac24 => frames * 6.0 * 0.65,
        ExportFormat::Flac16 => frames * 4.0 * 0.65,
        ExportFormat::Mp3 => {
            frames / f64::from(options.sample_rate) * f64::from(options.mp3_bitrate_kbps) * 125.0
        }
    }
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;
