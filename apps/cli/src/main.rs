// SPDX-License-Identifier: AGPL-3.0-only

mod analysis;
mod edit;

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use ndms_engine::{ParallelOfflineRenderer, Renderer, StreamingPolicy};
use ndms_export::{
    ExportFormat, ExportOptions, export_mix_with_renderer, export_stems_with_renderer,
};
use ndms_project::ProjectDocument;
use ndms_transport::{MeterMap, TempoMap};
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

#[derive(Parser)]
#[command(
    version,
    about = "Inspect, edit, save and render Nota projects with the NDMS Rust engine"
)]
struct Cli {
    #[command(subcommand)]
    command: Operation,
}

#[derive(Args)]
struct Input {
    /// Directory containing project.json
    bundle: PathBuf,
    /// Allow sample reads under an additional directory (repeatable)
    #[arg(long)]
    sample_root: Vec<PathBuf>,
}

impl Input {
    fn open(&self) -> Result<ProjectDocument> {
        ProjectDocument::open_with_roots(&self.bundle, &self.sample_root)
            .with_context(|| format!("could not open {}", self.bundle.display()))
    }
}

#[derive(Subcommand)]
enum Operation {
    /// Verify local models, transcribe an audio file, or separate four stems
    Analyze(analysis::Options),
    /// List available audio and MIDI endpoints without starting playback or recording
    Devices,
    /// Create an empty project, or import WAV, AIFF, FLAC, MP3 or a Standard MIDI File
    New {
        #[command(flatten)]
        target: edit::Destination,
        #[arg(long, visible_alias = "wav")]
        audio: Option<PathBuf>,
        #[arg(long, conflicts_with = "audio")]
        midi: Option<PathBuf>,
    },
    /// Apply mixer/tempo edits as one transaction and save to a new bundle
    SaveAs {
        #[command(flatten)]
        input: Input,
        /// Match a missing content-named sample by decoded WAV data (repeatable)
        #[arg(long, value_name = "WAV")]
        relink_sample: Vec<PathBuf>,
        #[command(flatten)]
        target: edit::Destination,
    },
    /// Read all recorded versions, parents and the current head
    History { bundle: PathBuf },
    /// Restore one saved version into a new editable bundle
    Checkout {
        bundle: PathBuf,
        version: String,
        destination: PathBuf,
    },
    /// Inspect the last interrupted session, optionally restoring to a new path
    Recover {
        recovery_dir: PathBuf,
        destination: Option<PathBuf>,
    },
    /// Report import warnings, track names, levels and clip counts
    Inspect {
        #[command(flatten)]
        input: Input,
        /// Include the migrated manifest
        #[arg(long)]
        manifest: bool,
    },
    /// Convert a beat, frame or zero-based bar through the project tempo map
    Time {
        #[command(flatten)]
        input: Input,
        #[arg(long, group = "position", required_unless_present_any = ["frame", "bar"])]
        beat: Option<f64>,
        #[arg(long, group = "position")]
        frame: Option<u64>,
        #[arg(long, group = "position")]
        bar: Option<u32>,
        #[arg(long, default_value_t = 48000, value_parser = clap::value_parser!(u32).range(1..))]
        rate: u32,
    },
    /// Write stereo audio to a new file without overwriting existing data
    Render {
        #[command(flatten)]
        input: Input,
        output: PathBuf,
        #[arg(long, default_value_t = 48000, value_parser = clap::value_parser!(u32).range(1..))]
        rate: u32,
        #[arg(long, default_value_t = 0)]
        start_frame: u64,
        /// Frame count, defaults to the rest of the arrangement
        #[arg(long)]
        frames: Option<u64>,
        /// Frames per render call. The default is the length of an export call.
        #[arg(long, default_value_t = 8192, value_parser = clap::value_parser!(u32).range(1..=65536))]
        block_size: u32,
        #[arg(long, value_enum, default_value_t = Format::Wav)]
        format: Format,
        /// Stream WAV sources from disk. Fail if a source cannot be streamed.
        #[arg(long)]
        stream_wav: bool,
        /// Render decoded audio tracks on 2–32 workers. Requires two active arrangement audio tracks.
        #[arg(long, conflicts_with_all = ["stream_wav", "stems"], value_parser = clap::value_parser!(u8).range(2..=32))]
        workers: Option<u8>,
        /// Write separate stems to a new directory
        #[arg(long)]
        stems: bool,
        /// Normalize using the true peak of the complete mix
        #[arg(long)]
        normalize: bool,
        /// Add one bar after the end of the selected range
        #[arg(long)]
        one_bar_tail: bool,
        /// Apply dither during 16-bit conversion
        #[arg(long)]
        dither: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    /// 32-bit float WAV
    Wav,
    /// Signed 16-bit integer WAV
    #[value(name = "pcm16")]
    Pcm16,
    #[value(name = "pcm24")]
    Pcm24,
    #[value(name = "flac16")]
    Flac16,
    #[value(name = "flac24")]
    Flac24,
    #[value(name = "mp3")]
    Mp3,
    /// Headerless interleaved little-endian float32
    #[value(name = "f32le")]
    F32le,
}

fn warnings(doc: &ProjectDocument) -> Vec<String> {
    let mut warnings = doc.warnings().to_vec();
    warnings.extend(MeterMap::load_warning(doc.manifest()));
    warnings
}

fn inspect(doc: &ProjectDocument, include_manifest: bool) -> Value {
    let manifest = doc.manifest();
    let tracks: Vec<_> = manifest["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, track)| {
            json!({
                "index":index, "name":track["name"], "type":track["type"],
                "volume":track["volume"], "pan":track["pan"],
                "audio_clips":track["audioClips"].as_array().map_or(0, Vec::len),
                "midi_clips":track["midiClips"].as_array().map_or(0, Vec::len),
            })
        })
        .collect();
    let mut warnings = warnings(doc);
    if !doc.root().as_os_str().is_empty()
        && let Err(error) = ndms_history::read_history(doc.root())
    {
        warnings.push(format!("Could not read version history. {error}"));
    }
    let mut result = json!({
        "original_version":doc.original_version(),
        "format_version":manifest["formatVersion"],
        "bpm":manifest["transport"]["bpm"],
        "track_count":tracks.len(), "tracks":tracks,
        "warnings":warnings,
    });
    if include_manifest {
        result["manifest"] = manifest.clone();
    }
    result
}

fn main() -> Result<()> {
    let result = match Cli::parse().command {
        Operation::Analyze(options) => options.run()?,
        Operation::Devices => serde_json::to_value(ndms_io::enumerate()?)?,
        Operation::New {
            target,
            audio,
            midi,
        } => {
            if let Some(file) = midi {
                target.write(ndms_session::ProjectSession::new(ndms_smf::import_smf(
                    &file,
                )?))?
            } else {
                target.create(audio)?
            }
        }
        Operation::SaveAs {
            input,
            relink_sample,
            target,
        } => {
            let mut session = ndms_session::ProjectSession::new(input.open()?);
            for path in relink_sample {
                let file = std::fs::File::open(&path)
                    .with_context(|| format!("could not open {}", path.display()))?;
                let (edit, _) = session.prepare_sample_relink()(file)
                    .with_context(|| format!("could not relink {}", path.display()))?;
                session.commit_preview(edit)?;
            }
            target.write(session)?
        }
        Operation::History { bundle } => {
            serde_json::to_value(ndms_history::read_history(&bundle)?)?
        }
        Operation::Checkout {
            bundle,
            version,
            destination,
        } => inspect(
            &ndms_history::checkout_version(&bundle, &version, &destination)?,
            false,
        ),
        Operation::Recover {
            recovery_dir,
            destination,
        } => {
            let recovery = ndms_history::RecoveryStore::new(&recovery_dir)
                .discover()?
                .context("no interrupted session found")?;
            if let Some(destination) = destination {
                inspect(&recovery.restore(&destination)?, false)
            } else {
                json!({"original_path": recovery.original_path, "saved_at": recovery.saved_at})
            }
        }
        Operation::Inspect { input, manifest } => inspect(&input.open()?, manifest),
        Operation::Time {
            input,
            beat,
            frame,
            bar,
            rate,
        } => {
            let doc = input.open()?;
            let tempo = TempoMap::from_manifest(doc.manifest())?;
            let meters = MeterMap::from_manifest(doc.manifest())?;
            let beat = match (beat, frame, bar) {
                (Some(beat), _, _) => beat,
                (_, Some(frame), _) => tempo.frame_to_beat(frame, rate),
                (_, _, Some(bar)) => meters.beat_at_bar(bar),
                _ => unreachable!("clap requires a position"),
            };
            ensure!(
                beat.is_finite() && beat >= 0.0,
                "beat must be finite and nonnegative"
            );
            let sample = tempo.sample_at(beat, rate);
            ensure!(
                sample.is_finite() && sample < u64::MAX as f64,
                "position is out of range"
            );
            let marker = meters.at_beat(beat).marker;
            json!({
                "beat":beat, "frame":frame.unwrap_or_else(||tempo.beat_to_frame(beat, rate)),
                "bar":meters.bar_at_beat(beat), "bpm":tempo.bpm_at(beat),
                "meter":[marker.numerator, marker.denominator], "sample_rate":rate,
            })
        }
        Operation::Render {
            input,
            output,
            rate,
            start_frame,
            frames,
            block_size,
            format,
            stream_wav,
            workers,
            stems,
            normalize,
            one_bar_tail,
            dither,
        } => {
            let doc = input.open()?;
            let policy = if stream_wav {
                StreamingPolicy::Disk
            } else {
                StreamingPolicy::Memory
            };
            let damaged = std::cell::RefCell::new(BTreeSet::new());
            let note = |notices: &[String]| damaged.borrow_mut().extend(notices.iter().cloned());
            let prepare = |doc: &ProjectDocument, rate| {
                let renderer = Renderer::prepare_with_streaming(doc, rate, policy)?;
                note(renderer.damaged_devices());
                Ok::<_, ndms_export::ExportError>(renderer)
            };
            let range = match frames {
                Some(count) => {
                    ensure!(count > 0, "empty render range");
                    Some(
                        start_frame
                            ..start_frame
                                .checked_add(count)
                                .context("render range overflow")?,
                    )
                }
                None if start_frame == 0 => None,
                None => Some(start_frame..prepare(&doc, rate)?.duration_frames()),
            };
            let format = match format {
                Format::Wav => ExportFormat::WavF32,
                Format::Pcm16 => ExportFormat::Wav16,
                Format::Pcm24 => ExportFormat::Wav24,
                Format::Flac16 => ExportFormat::Flac16,
                Format::Flac24 => ExportFormat::Flac24,
                Format::Mp3 => ExportFormat::Mp3,
                Format::F32le => ExportFormat::F32le,
            };
            ensure!(
                !dither || matches!(format, ExportFormat::Wav16 | ExportFormat::Flac16),
                "dither requires pcm16 or flac16"
            );
            let options = ExportOptions {
                format,
                range,
                sample_rate: rate,
                one_bar_tail,
                dither,
                normalize,
                block_size: block_size as usize,
                ..Default::default()
            };
            let cancel = AtomicBool::new(false);
            let report = if let Some(count) = workers {
                export_mix_with_renderer(&doc, &output, &options, &cancel, |doc, rate| {
                    let count = usize::from(count);
                    let renderer = ParallelOfflineRenderer::prepare(doc, rate, count)?;
                    note(renderer.damaged_devices());
                    Ok(renderer)
                })
            } else if stems {
                export_stems_with_renderer(&doc, &output, &options, &cancel, prepare)
            } else {
                export_mix_with_renderer(&doc, &output, &options, &cancel, prepare)
            }
            .with_context(|| format!("could not create {}", output.display()))?;
            let mut warnings = warnings(&doc);
            warnings.extend(damaged.into_inner());
            json!({
                "frames":report.frames, "start_frame":start_frame, "sample_rate":rate,
                "channels":2, "block_size":block_size, "warnings":warnings,
                "gain":report.gain, "files":report.files,
            })
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
