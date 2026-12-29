// SPDX-License-Identifier: AGPL-3.0-only
// Offline render and stem export behavior adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod codec;
mod peak;
mod publish;
mod renderer;
mod streaming;
mod track;

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use ndms_engine::{RenderError, Renderer};
use ndms_project::{ProjectDocument, ProjectError};
use ndms_transport::{MeterMarker, TempoMap, TimeError};
use serde_json::{Value, json};
use tempfile::{Builder, NamedTempFile};
use thiserror::Error;

use codec::Output;
use peak::TruePeak;
pub use renderer::ExportRenderer;
pub use streaming::StreamingEncoder;
pub use track::{
    FreezeRenderer, FrozenTrack, bounce_range, bounce_range_with_progress, freeze_track,
    freeze_track_with_progress,
};

type Frame = [f32; 2];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportFormat {
    F32le,
    WavF32,
    Wav16,
    Wav24,
    Flac16,
    Flac24,
    Mp3,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::F32le => "f32le",
            Self::WavF32 | Self::Wav16 | Self::Wav24 => "wav",
            Self::Flac16 | Self::Flac24 => "flac",
            Self::Mp3 => "mp3",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StemRouting {
    /// Nota 0.64.1 mutes every other non-return track, including group buses.
    Nota,
    /// Keep the path through parent buses open and print groups with their members.
    GroupMix,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StemDestination {
    NewFolder,
    ExistingFolder,
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub format: ExportFormat,
    pub sample_rate: u32,
    /// Half-open range in frames at the export rate. Defaults to the full arrangement.
    /// A range starts from silence: effects hear nothing from before it, and notes that are
    /// already down are struck again (AudioExporter.cs 173-175 at ea4778c2).
    pub range: Option<Range<u64>>,
    /// Signed distance in frames from the range's first frame to the song position there.
    pub start_phase: f64,
    pub one_bar_tail: bool,
    pub stem_routing: StemRouting,
    pub stem_destination: StemDestination,
    pub normalize: bool,
    pub dither: bool,
    pub mp3_bitrate_kbps: u16,
    /// Frames per render call. Gain ramps can depend on it, so the default is the
    /// length that Nota uses to export and freeze.
    pub block_size: usize,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::WavF32,
            sample_rate: 48_000,
            range: None,
            start_phase: 0.0,
            one_bar_tail: false,
            stem_routing: StemRouting::Nota,
            stem_destination: StemDestination::NewFolder,
            normalize: false,
            dither: false,
            mp3_bitrate_kbps: 320,
            block_size: 8192,
        }
    }
}

/// Returns the frame at which the optional one-bar export tail ends. Nota counts that bar
/// with the numerator of the base signature, even when the song has time-signature markers
/// (ExportWindow.cs 48 and 217, Meter.cs 19 at ea4778c2).
pub fn one_bar_tail_end(tempo: &TempoMap, base: MeterMarker, end: u64, sample_rate: u32) -> u64 {
    let end_beat = tempo.frame_to_beat(end, sample_rate);
    tempo.beat_to_frame(end_beat + f64::from(base.numerator), sample_rate)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportProgress {
    Preparing,
    Rendering {
        completed: u64,
        total: u64,
    },
    MeasuringPeak {
        completed: u64,
        total: u64,
    },
    Encoding {
        completed: u64,
        total: u64,
    },
    Stem {
        number: usize,
        count: usize,
        completed: u64,
        total: u64,
    },
    Publishing,
}

impl ExportProgress {
    /// The share of the whole export that is done, or `None` while a renderer is prepared.
    /// A normalized mix spends 70 % on its render, and normalized stems 15 % on the peak of the
    /// mix (AudioExporter.cs 47-48, 97-114).
    pub fn overall(self, normalize: bool) -> Option<f64> {
        let part = |completed: u64, total: u64| completed as f64 / total.max(1) as f64;
        Some(match self {
            Self::Preparing => return None,
            Self::Rendering { completed, total } => {
                part(completed, total) * if normalize { 0.7 } else { 1.0 }
            }
            Self::Encoding { completed, total } => 0.7 + 0.3 * part(completed, total),
            Self::MeasuringPeak { completed, total } => 0.15 * part(completed, total),
            Self::Stem {
                number,
                count,
                completed,
                total,
            } => {
                let base = if normalize { 0.15 } else { 0.0 };
                let stems = number.saturating_sub(1) as f64 + part(completed, total);
                base + (1.0 - base) * stems / count.max(1) as f64
            }
            Self::Publishing => 1.0,
        })
    }
}

#[derive(Debug)]
pub struct ExportReport {
    pub frames: u64,
    pub gain: f32,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("export was cancelled")]
    Cancelled,
    #[error("invalid export: {0}")]
    Invalid(&'static str),
    #[error("export destination already exists: {0}")]
    DestinationExists(PathBuf),
    #[error("audio encoding failed: {0}")]
    Encoding(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error(transparent)]
    Timeline(#[from] TimeError),
}

/// Uses a fresh renderer so the playback device and playhead are unaffected.
pub fn export_mix(
    doc: &ProjectDocument,
    destination: &Path,
    options: &ExportOptions,
    cancel: &AtomicBool,
) -> Result<ExportReport, ExportError> {
    export_mix_with_renderer(doc, destination, options, cancel, prepare_renderer)
}

/// Renders with a fresh offline renderer, which may host blocking plug-in workers.
/// A preparation or processing error prevents publication.
/// The factory receives an arrangement snapshot with loop and metronome disabled.
/// Use `Renderer::prepare_with_custom` with an offline approval snapshot for Custom
/// devices alone, or `HostedOfflineRenderer::prepare_with_custom` with independently
/// opened offline inserts when the same graph also hosts external plug-ins.
pub fn export_mix_with_renderer<R: ExportRenderer>(
    doc: &ProjectDocument,
    destination: &Path,
    options: &ExportOptions,
    cancel: &AtomicBool,
    prepare: impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
) -> Result<ExportReport, ExportError> {
    export_mix_with_progress(doc, destination, options, cancel, prepare, |_| {})
}

pub fn export_mix_with_progress<R: ExportRenderer>(
    doc: &ProjectDocument,
    destination: &Path,
    options: &ExportOptions,
    cancel: &AtomicBool,
    prepare: impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
    progress: impl FnMut(ExportProgress),
) -> Result<ExportReport, ExportError> {
    let parent = publish::destination_parent(destination, cancel)?;
    let mut stage = NamedTempFile::new_in(parent)?;
    let file = stage.as_file_mut();
    let report =
        write_mix_with_progress(doc, file, destination, options, cancel, prepare, progress)?;
    stage
        .into_temp_path()
        .persist_noclobber(destination)
        .map_err(|error| publish::destination_error(destination, error.error))?;
    Ok(report)
}

/// Write a finished mix for `destination` to `file` and leave the destination alone.
/// The caller moves the file there, and answers for whatever the move replaces.
pub fn write_mix_with_progress<R: ExportRenderer>(
    doc: &ProjectDocument,
    file: &mut File,
    destination: &Path,
    options: &ExportOptions,
    cancel: &AtomicBool,
    mut prepare: impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
    mut progress: impl FnMut(ExportProgress),
) -> Result<ExportReport, ExportError> {
    let parent = publish::output_parent(destination, cancel)?;
    progress(ExportProgress::Preparing);
    let mut render = Offline::with_renderer(doc, options, cancel, &mut prepare)?;
    let gain = if options.normalize {
        render.normalized(file, parent, &mut progress)?
    } else {
        render.encode(file, 1.0, |completed, total| {
            progress(ExportProgress::Rendering { completed, total });
        })?;
        1.0
    };
    progress(ExportProgress::Publishing);
    file.sync_all()?;
    check_cancel(cancel)?;
    Ok(ExportReport {
        frames: render.len(),
        gain,
        files: vec![destination.to_owned()],
    })
}

/// Render each non-return track with the selected group routing and the original returns.
/// A new folder is published atomically. In a selected existing folder, each
/// complete file is published without replacement after checking the entire set.
pub fn export_stems(
    doc: &ProjectDocument,
    destination: &Path,
    options: &ExportOptions,
    cancel: &AtomicBool,
) -> Result<ExportReport, ExportError> {
    export_stems_with_renderer(doc, destination, options, cancel, prepare_renderer)
}

/// Prepares a fresh renderer for the mix and each isolated stem, keeping graph
/// and hosted plug-in state independent between renders. The factory receives
/// the same playback-neutral snapshot and supports the same bindings as
/// [`export_mix_with_renderer`].
pub fn export_stems_with_renderer<R: ExportRenderer>(
    doc: &ProjectDocument,
    destination: &Path,
    options: &ExportOptions,
    cancel: &AtomicBool,
    prepare: impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
) -> Result<ExportReport, ExportError> {
    export_stems_with_progress(doc, destination, options, cancel, prepare, |_| {})
}

pub fn export_stems_with_progress<R: ExportRenderer>(
    doc: &ProjectDocument,
    destination: &Path,
    options: &ExportOptions,
    cancel: &AtomicBool,
    mut prepare: impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
    mut progress: impl FnMut(ExportProgress),
) -> Result<ExportReport, ExportError> {
    let parent = match options.stem_destination {
        StemDestination::NewFolder => publish::destination_parent(destination, cancel)?,
        StemDestination::ExistingFolder => {
            check_cancel(cancel)?;
            publish::existing_folder(destination)?;
            destination
        }
    };
    progress(ExportProgress::Preparing);
    let mut mix = Offline::with_renderer(doc, options, cancel, &mut prepare)?;
    let stem_options = ExportOptions {
        range: Some(mix.range.clone()),
        one_bar_tail: false,
        ..options.clone()
    };
    let tracks = doc.manifest()["tracks"]
        .as_array()
        .ok_or(ExportError::Invalid("tracks must be an array"))?;
    let stems: Vec<_> = tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track["type"] != 2)
        .collect();
    if stems.is_empty() {
        return Err(ExportError::Invalid("there are no non-return tracks"));
    }
    let gain = if options.normalize {
        mix.scan(|completed, total| progress(ExportProgress::MeasuringPeak { completed, total }))?
    } else {
        1.0
    };
    let frames = mix.len();
    drop(mix);

    let stage = Builder::new().prefix(".ndms-stems-").tempdir_in(parent)?;
    let count = stems.len();
    let mut files = Vec::with_capacity(count);
    for (index, track) in stems {
        check_cancel(cancel)?;
        let isolated = stem_snapshot(doc, index, files.is_empty(), options.stem_routing)?;
        let name = format!(
            "{:02} {} {}.{}",
            files.len() + 1,
            if track["type"].as_i64() == Some(1) {
                "Inst"
            } else {
                "Audio"
            },
            track["id"].as_i64().unwrap_or(index as i64),
            options.format.extension()
        );
        let path = destination.join(&name);
        if options.stem_destination == StemDestination::ExistingFolder {
            publish::require_vacant(&path)?;
        }
        let mut file = File::create_new(stage.path().join(&name))?;
        progress(ExportProgress::Preparing);
        let mut render = Offline::with_renderer(&isolated, &stem_options, cancel, &mut prepare)?;
        let number = files.len() + 1;
        render.encode(&mut file, gain, |completed, total| {
            progress(ExportProgress::Stem {
                number,
                count,
                completed,
                total,
            });
        })?;
        file.sync_all()?;
        files.push(path);
    }
    progress(ExportProgress::Publishing);
    check_cancel(cancel)?;
    match options.stem_destination {
        StemDestination::NewFolder => {
            publish::rename_noreplace(stage.path(), destination)
                .map_err(|error| publish::destination_error(destination, error))?;
            let _ = stage.keep();
        }
        StemDestination::ExistingFolder => {
            publish::existing_folder(destination)?;
            for path in &files {
                publish::require_vacant(path)?;
            }
            for path in &files {
                let staged = stage
                    .path()
                    .join(path.file_name().expect("generated stem name"));
                publish::rename_noreplace(&staged, path)
                    .map_err(|error| publish::destination_error(path, error))?;
            }
        }
    }
    Ok(ExportReport {
        frames,
        gain,
        files,
    })
}

fn ancestors(tracks: &[Value], index: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(Some(index), |&i| {
        let parent = usize::try_from(tracks[i]["groupId"].as_u64()?).ok()?;
        (parent < tracks.len()).then_some(parent)
    })
    .skip(1)
    .take(tracks.len())
}

fn stem_snapshot(
    doc: &ProjectDocument,
    target: usize,
    first: bool,
    routing: StemRouting,
) -> Result<ProjectDocument, ExportError> {
    let mut manifest = doc.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().expect("validated tracks");
    let original = doc.manifest()["tracks"]
        .as_array()
        .expect("validated tracks");
    for (i, track) in tracks.iter_mut().enumerate() {
        if track["type"] == 2 {
            continue;
        }
        // SetMute(true) clears Solo. Only the first target has never been muted
        // by a previous pass. Keep clips intact for MIDI routing and pre-fader keys.
        if !first || i != target || track["solo"] != true {
            track["solo"] = json!(false);
            track["muteBeforeSolo"] = json!(false);
        }
        let muted = if i == target {
            false
        } else if routing == StemRouting::GroupMix {
            !ancestors(original, target).any(|parent| parent == i)
                && (track["mute"] == true || !ancestors(original, i).any(|parent| parent == target))
        } else {
            true
        };
        track["mute"] = json!(muted);
    }
    Ok(doc.with_session_manifest(manifest)?)
}

struct Offline<'a, R> {
    renderer: R,
    range: Range<u64>,
    block: Vec<Frame>,
    options: &'a ExportOptions,
    cancel: &'a AtomicBool,
}

impl<'a> Offline<'a, Renderer> {
    fn new(
        doc: &ProjectDocument,
        options: &'a ExportOptions,
        cancel: &'a AtomicBool,
    ) -> Result<Self, ExportError> {
        Self::with_renderer(doc, options, cancel, &mut prepare_renderer)
    }
}

impl<'a, R: ExportRenderer> Offline<'a, R> {
    fn with_renderer(
        doc: &ProjectDocument,
        options: &'a ExportOptions,
        cancel: &'a AtomicBool,
        prepare: &mut impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
    ) -> Result<Self, ExportError> {
        let mut prepare = |doc: &ProjectDocument, rate| {
            prepare(doc, rate).map_err(|error| interrupted(cancel, error))
        };
        check_cancel(cancel)?;
        if options.sample_rate == 0 {
            return Err(RenderError::InvalidSampleRate.into());
        }
        if options.block_size == 0 || options.block_size > 65_536 {
            return Err(ExportError::Invalid("block size must be in 1..=65536"));
        }
        let transport = &doc.manifest()["transport"];
        let renderer = if ["loopOn", "metronomeOn"]
            .into_iter()
            .any(|key| transport[key] == true)
        {
            let mut manifest = doc.manifest().clone();
            manifest["transport"]["loopOn"] = json!(false);
            manifest["transport"]["metronomeOn"] = json!(false);
            prepare(&doc.with_manifest(manifest)?, options.sample_rate)?
        } else {
            prepare(doc, options.sample_rate)?
        };
        renderer.validate_for_export()?;
        if renderer.position() != 0 || renderer.sample_rate() != f64::from(options.sample_rate) {
            return Err(ExportError::Invalid(
                "offline renderer must begin at zero at the export sample rate",
            ));
        }
        let mut range = options
            .range
            .clone()
            .unwrap_or(0..renderer.duration_frames());
        if range.end < range.start {
            return Err(ExportError::Invalid("range ends before it starts"));
        }
        const MAX_EXACT_FRAME: u64 = 1 << 53;
        if options.one_bar_tail {
            let tempo = TempoMap::from_manifest(doc.manifest())?;
            let base = MeterMarker::base(doc.manifest());
            range.end = one_bar_tail_end(&tempo, base, range.end, options.sample_rate);
        }
        if range.end >= MAX_EXACT_FRAME || range.end < range.start {
            return Err(ExportError::Invalid("range exceeds the timeline limit"));
        }
        if range.is_empty() {
            return Err(ExportError::Invalid("export range is empty"));
        }
        Ok(Self {
            renderer,
            range,
            block: vec![[0.0; 2]; options.block_size],
            options,
            cancel,
        })
    }

    fn len(&self) -> u64 {
        self.range.end - self.range.start
    }

    fn render(
        &mut self,
        progress: impl FnMut(u64, u64),
        mut write: impl FnMut(&[Frame]) -> Result<(), ExportError>,
    ) -> Result<(), ExportError> {
        self.render_blocks(progress, |renderer, frames| {
            renderer.render_block(frames)?;
            write(frames)
        })
    }

    fn render_blocks(
        &mut self,
        mut progress: impl FnMut(u64, u64),
        mut process: impl FnMut(&mut R, &mut [Frame]) -> Result<(), ExportError>,
    ) -> Result<(), ExportError> {
        let (start, len) = (self.range.start, self.len());
        progress(0, len);
        if start != 0 || self.options.start_phase != 0.0 {
            self.renderer.seek(start, self.options.start_phase)?;
            if self.renderer.position() != start {
                return Err(ExportError::Invalid(
                    "offline renderer could not start at the range",
                ));
            }
        }
        while self.renderer.position() < self.range.end {
            self.render_next(self.range.end, &mut process)?;
            progress(self.renderer.position() - start, len);
        }
        check_cancel(self.cancel)
    }

    fn render_next(
        &mut self,
        limit: u64,
        process: impl FnOnce(&mut R, &mut [Frame]) -> Result<(), ExportError>,
    ) -> Result<(), ExportError> {
        check_cancel(self.cancel)?;
        let start = self.renderer.position();
        let count = (limit - start).min(self.block.len() as u64);
        process(&mut self.renderer, &mut self.block[..count as usize])
            .map_err(|error| interrupted(self.cancel, error))?;
        if self.renderer.position() != start + count {
            return Err(ExportError::Invalid(
                "offline renderer advanced by a different frame count",
            ));
        }
        Ok(())
    }

    fn encode(
        &mut self,
        file: &mut File,
        gain: f32,
        progress: impl FnMut(u64, u64),
    ) -> Result<(), ExportError> {
        let mut encoder = Output::new(|| Ok(file), self.options, self.len(), gain)?;
        self.render(progress, |frames| encoder.write(frames))?;
        encoder.finish()
    }

    fn scan(&mut self, progress: impl FnMut(u64, u64)) -> Result<f32, ExportError> {
        let mut peak = TruePeak::default();
        self.render(progress, |frames| {
            peak.feed(frames);
            Ok(())
        })?;
        Ok(peak.gain())
    }

    fn normalized(
        &mut self,
        file: &mut File,
        parent: &Path,
        progress: &mut impl FnMut(ExportProgress),
    ) -> Result<f32, ExportError> {
        let mut pcm = tempfile::tempfile_in(parent)?;
        let mut buffer = BufWriter::new(&mut pcm);
        let mut peak = TruePeak::default();
        self.render(
            |completed, total| progress(ExportProgress::Rendering { completed, total }),
            |frames| {
                peak.feed(frames);
                for &sample in frames.as_flattened() {
                    buffer.write_all(&sample.to_le_bytes())?;
                }
                Ok(())
            },
        )?;
        buffer.flush()?;
        drop(buffer);
        pcm.rewind()?;
        let gain = peak.gain();
        let mut read = BufReader::new(pcm);
        let mut encoder = Output::new(|| Ok(file), self.options, self.len(), gain)?;
        let total = self.len();
        let mut remaining = total;
        progress(ExportProgress::Encoding {
            completed: 0,
            total,
        });
        while remaining > 0 {
            check_cancel(self.cancel)?;
            let count = remaining.min(self.block.len() as u64);
            let block = &mut self.block[..count as usize];
            let mut bytes = [0; 4];
            for sample in block.as_flattened_mut() {
                read.read_exact(&mut bytes)?;
                *sample = f32::from_le_bytes(bytes);
            }
            encoder.write(block)?;
            remaining -= count;
            progress(ExportProgress::Encoding {
                completed: total - remaining,
                total,
            });
        }
        encoder.finish()?;
        Ok(gain)
    }
}

fn prepare_renderer(doc: &ProjectDocument, rate: u32) -> Result<Renderer, ExportError> {
    Ok(Renderer::prepare(doc, rate)?)
}

/// Cancelling a render also ends its plug-in workers, which then fail in their own ways.
fn interrupted(cancel: &AtomicBool, error: ExportError) -> ExportError {
    check_cancel(cancel).err().unwrap_or(error)
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), ExportError> {
    if cancel.load(Ordering::Relaxed) {
        Err(ExportError::Cancelled)
    } else {
        Ok(())
    }
}
