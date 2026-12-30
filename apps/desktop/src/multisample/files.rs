// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from MosaicCreateWindow.cs, MosaicLibrary.cs and SfzImporter.cs at ea4778c2.

//! Everything here can take long, so it runs on a worker and stops when it is cancelled.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, mpsc};

use eframe::egui::Context;
use ndms_instruments::mosaic_sfz;
use ndms_mcp::{SfzSamples, multisample_pitch, multisample_pitches_wanted};
use ndms_session::{
    Command, CommandSnapshot, DeviceKind, EditPreview, PreparedFactoryMosaicPreset, TrackId,
    TrackKind, TrackReservation,
};

use crate::devices_editor::open_sample;

/// One Mosaic program holds as many samples.
pub(super) const MAX_FILES: usize = 4096;
const MAX_SFZ_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const EXTENSION: &str = "notapreset";
const CANCELLED: &str = "Cancelled.";

#[derive(Default)]
pub(super) struct Progress {
    cancelled: AtomicBool,
    done: AtomicUsize,
    /// 0 until the work is counted.
    total: AtomicUsize,
}

impl Progress {
    pub(super) fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    fn check(&self) -> Result<(), String> {
        if self.cancelled() {
            return Err(CANCELLED.into());
        }
        Ok(())
    }

    fn start(&self, total: usize) {
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
    }

    fn step(&self) {
        self.done.fetch_add(1, Relaxed);
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        (self.done.load(Relaxed), self.total.load(Relaxed))
    }
}

/// Work does not begin while a test holds this lock, so the test can draw frames beside it.
#[cfg(test)]
pub(crate) type Gate = Arc<std::sync::Mutex<()>>;

pub(super) struct Job<T> {
    pub(super) progress: Arc<Progress>,
    result: mpsc::Receiver<Result<T, String>>,
}

impl<T: Send + 'static> Job<T> {
    pub(super) fn start(
        ctx: &Context,
        work: impl FnOnce(&Progress) -> Result<T, String> + Send + 'static,
    ) -> Result<Self, String> {
        let progress = Arc::new(Progress::default());
        let (send, result) = mpsc::channel();
        let (shared, repaint) = (Arc::clone(&progress), ctx.clone());
        #[cfg(test)]
        let gate = ctx.data(|data| data.get_temp::<Gate>(eframe::egui::Id::NULL));
        std::thread::Builder::new()
            .name("ndms-multisample".into())
            .spawn(move || {
                #[cfg(test)]
                drop(gate.as_ref().map(|gate| gate.lock()));
                let _ = send.send(work(&shared));
                repaint.request_repaint();
            })
            .map_err(|error| error.to_string())?;
        Ok(Self { progress, result })
    }
}

impl<T> Job<T> {
    /// The result, once. A worker that ended without one failed.
    pub(super) fn poll(&self) -> Option<Result<T, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("The work stopped.".into())),
        }
    }

    pub(super) fn cancel(&self) {
        self.progress.cancelled.store(true, Relaxed);
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) enum Found {
    Samples(Samples),
    /// A dropped folder with an SFZ is that instrument.
    Sfz(PathBuf),
}

pub(super) struct Samples {
    pub(super) paths: Vec<PathBuf>,
    pub(super) names: Vec<String>,
    pub(super) pitches: Vec<Option<f64>>,
    pub(super) bytes: u64,
}

fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    path.extension()
        .is_some_and(|ext| wanted.iter().any(|wanted| ext.eq_ignore_ascii_case(wanted)))
}

pub(crate) fn is_audio(path: &Path) -> bool {
    has_extension(path, &["wav", "flac", "mp3", "aif", "aiff"])
}

/// Every audio file of `inputs` and of the folders below them. Links are not followed, so a
/// folder stays inside the ones that were approved.
pub(super) fn find(
    inputs: &[PathBuf],
    approved: &[PathBuf],
    sfz: bool,
    progress: &Progress,
) -> Result<Found, String> {
    let mut samples = Vec::new();
    let mut programs = Vec::new();
    let mut folders = Vec::new();
    for input in inputs {
        let input =
            fs::canonicalize(input).map_err(|error| format!("{} · {error}", name(input)))?;
        if !approved.is_empty() && !approved.iter().any(|root| input.starts_with(root)) {
            return Err(format!("{} is outside the sample folders.", name(&input)));
        }
        if input.is_dir() {
            folders.push(input);
        } else if is_audio(&input) {
            let bytes = input.metadata().map_or(0, |metadata| metadata.len());
            samples.push((input, bytes));
        }
    }
    let root = folders.first().cloned();
    while let Some(folder) = folders.pop() {
        progress.check()?;
        // Nota maps what it can read of a folder.
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                folders.push(path);
            } else if !kind.is_file() {
                continue;
            } else if is_audio(&path) {
                if samples.len() == MAX_FILES {
                    return Err(format!(
                        "One multisample takes up to {MAX_FILES} files. Choose a smaller folder."
                    ));
                }
                let bytes = entry.metadata().map_or(0, |metadata| metadata.len());
                samples.push((path, bytes));
                progress.step();
            } else if sfz && has_extension(&path, &["sfz"]) {
                programs.push(path);
            }
        }
    }
    if let Some(root) = root
        && !programs.is_empty()
        && let Some(program) = first_program(&root, programs, progress)?
    {
        return Ok(Found::Sfz(program));
    }
    samples.sort_by_cached_key(|(path, _)| path.to_string_lossy().to_uppercase());
    let bytes = samples.iter().map(|(_, bytes)| bytes).sum();
    let paths: Vec<_> = samples.into_iter().map(|(path, _)| path).collect();
    let names: Vec<_> = paths.iter().map(|path| name(path)).collect();
    let pitches = listen(&paths, &names, progress)?;
    Ok(Found::Samples(Samples {
        paths,
        names,
        pitches,
        bytes,
    }))
}

pub(super) fn name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The first SFZ of a folder that no other one there includes.
fn first_program(
    root: &Path,
    mut programs: Vec<PathBuf>,
    progress: &Progress,
) -> Result<Option<PathBuf>, String> {
    programs.sort_by_cached_key(|path| path.to_string_lossy().to_uppercase());
    let relative = |path: &Path| {
        let parts = path.strip_prefix(root).ok()?.iter();
        let parts: Option<Vec<_>> = parts.map(|part| part.to_str()).collect();
        Some(parts?.join("/"))
    };
    let mut texts = BTreeMap::new();
    for path in &programs {
        progress.check()?;
        let read = open_sample(path).and_then(|file| {
            let mut bytes = Vec::new();
            file.take(MAX_SFZ_BYTES).read_to_end(&mut bytes)?;
            Ok(mosaic_sfz::sfz_text(&bytes))
        });
        if let (Some(key), Ok(text)) = (relative(path), read) {
            texts.insert(key, text);
        }
    }
    let mut included = BTreeSet::new();
    for (entry, text) in &texts {
        progress.check()?;
        let _ = mosaic_sfz::convert_sfz(
            entry,
            text,
            &BTreeMap::new(),
            |path| {
                let text = texts.get(path)?;
                included.insert(path.to_owned());
                Some(text.clone())
            },
            |path| Some(path.to_owned()),
        );
    }
    Ok(programs
        .into_iter()
        .find(|path| relative(path).is_some_and(|path| !included.contains(&path))))
}

fn listen(
    paths: &[PathBuf],
    names: &[String],
    progress: &Progress,
) -> Result<Vec<Option<f64>>, String> {
    let wanted = multisample_pitches_wanted(names);
    let mut pitches = vec![None; paths.len()];
    progress.start(wanted.len());
    for index in wanted {
        progress.check()?;
        pitches[index] = pitch(&paths[index]);
        progress.step();
    }
    Ok(pitches)
}

/// The fundamental in the first 1.5 seconds of a file (MosaicLibrary.DetectNote).
fn pitch(path: &Path) -> Option<f64> {
    let mut reader = ndms_import::ImportReader::open_file(open_sample(path).ok()?).ok()?;
    let sample_rate = reader.metadata().sample_rate;
    let frames = reader.read((f64::from(sample_rate) * 1.5) as usize).ok()?;
    multisample_pitch(&ndms_media::Audio {
        sample_rate,
        frames,
    })
}

/// One preset to write.
pub(super) struct Draft {
    pub(super) name: String,
    /// The program with a reference to each file.
    pub(super) program: String,
}

/// The program to load after the presets are written.
pub(super) struct Load {
    /// The program with a slot number for each file.
    pub(super) program: String,
    pub(super) samples: Vec<PathBuf>,
}

pub(super) enum PreviewDestination {
    Replace(TrackId),
    NewTrack(TrackReservation),
}

pub(super) struct PreviewTarget {
    pub(super) snapshot: CommandSnapshot,
    pub(super) destination: PreviewDestination,
}

pub(super) struct Created {
    pub(super) count: usize,
    pub(super) name: String,
    pub(super) preset: Result<PreparedFactoryMosaicPreset, String>,
    pub(super) preview: Option<(EditPreview, TrackId)>,
}

/// Write the presets as Nota does. A preset of the same name is replaced (PresetService.Save).
pub(super) fn create(
    folder: &Path,
    drafts: &[Draft],
    load: &Load,
    target: Option<PreviewTarget>,
    progress: &Progress,
) -> Result<Created, String> {
    let failed = |error: std::io::Error| format!("Could not save the presets: {error}");
    progress.start(drafts.len() + load.samples.len());
    fs::create_dir_all(folder).map_err(failed)?;
    for draft in drafts {
        save(folder, draft).map_err(failed)?;
        progress.step();
    }
    let (preset, preview) =
        match prepare_with_preview(&load.program, &load.samples, target, progress) {
            Ok((preset, preview)) => (Ok(preset), preview),
            Err(error) => (Err(error), None),
        };
    Ok(Created {
        count: drafts.len(),
        name: drafts
            .first()
            .map(|draft| draft.name.clone())
            .unwrap_or_default(),
        preset,
        preview,
    })
}

fn save(folder: &Path, draft: &Draft) -> std::io::Result<()> {
    let mut stage = tempfile::NamedTempFile::new_in(folder)?;
    stage.write_all(document(draft).as_bytes())?;
    stage.as_file().sync_all()?;
    stage.persist(folder.join(format!("{}.{EXTENSION}", file_name(&draft.name))))?;
    Ok(())
}

fn document(draft: &Draft) -> String {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "PascalCase")]
    struct Document<'a> {
        format_version: u32,
        display_name: &'a str,
        r#type: &'a str,
        device_name: &'a str,
        builtin_kind: i32,
        params: [f32; 0],
        named_params: BTreeMap<&'a str, f32>,
        mosaic_program: &'a str,
        plugin_id: &'a str,
        state_base64: &'a str,
    }
    serde_json::to_string_pretty(&Document {
        format_version: 1,
        display_name: &draft.name,
        r#type: "builtin-instrument",
        device_name: "Nota Mosaic",
        builtin_kind: 17,
        params: [],
        named_params: BTreeMap::new(),
        mosaic_program: &draft.program,
        plugin_id: "",
        state_base64: "",
    })
    .expect("a preset is plain JSON")
}

/// A name that every supported system accepts.
pub(super) fn file_name(name: &str) -> String {
    let mut result: String = name
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .collect();
    while result.len() > 200 {
        result.pop();
    }
    let result = result.trim().trim_end_matches('.');
    if result.is_empty() {
        return "Pack".into();
    }
    if let Some(rest) = result.strip_prefix('.') {
        return format!("_{rest}");
    }
    result.to_owned()
}

/// Where a preset finds a file: relative to the samples folder, so that it can move with it.
pub(super) fn reference(path: &Path, samples: Option<&Path>) -> String {
    let relative = samples.and_then(|samples| path.strip_prefix(samples).ok());
    if let Some(relative) = relative.filter(|path| !path.as_os_str().is_empty()) {
        let parts: Vec<_> = relative.iter().map(|part| part.to_string_lossy()).collect();
        return format!("samples:{}", parts.join("/"));
    }
    path.to_string_lossy().into_owned()
}

/// Convert the samples one at a time, so that a large instrument does not fill the memory. The
/// zones of a file that cannot be read are left out and counted. When `target` is given, also
/// build the session `EditPreview` on this background thread so the UI thread only commits.
fn prepare_with_preview(
    program: &str,
    paths: &[PathBuf],
    target: Option<PreviewTarget>,
    progress: &Progress,
) -> Result<(PreparedFactoryMosaicPreset, Option<(EditPreview, TrackId)>), String> {
    let mut samples = SfzSamples::default();
    let mut slots = Vec::with_capacity(paths.len());
    let mut next = 0..;
    for path in paths {
        progress.check()?;
        let read = match open_sample(path) {
            Ok(file) => samples.add(file, || progress.cancelled())?,
            Err(_) => false,
        };
        slots.push(if read { next.next() } else { None });
        progress.step();
    }
    if !slots.iter().any(Option::is_some) {
        return Err("None of the samples could be read.".into());
    }
    let names: Vec<_> = paths.iter().map(|path| name(path)).collect();
    let program = ndms_instruments::mosaic_program_with_named_roots(program, &names);
    let program = if slots.contains(&None) {
        ndms_instruments::mosaic_program_with_samples(&program, &slots)
    } else {
        program
    };
    let preset =
        PreparedFactoryMosaicPreset::from_import(program, samples.into_files(), Vec::new())
            .map_err(|error| error.to_string())?;
    let preview = target.and_then(|target| {
        let (track, commands) = match target.destination {
            PreviewDestination::Replace(track) => (
                track,
                vec![Command::LoadFactoryMosaicPreset {
                    track,
                    chain: None,
                    preset: preset.clone(),
                }],
            ),
            PreviewDestination::NewTrack(reservation) => {
                let track = reservation.id();
                (
                    track,
                    vec![
                        Command::CreateReservedTrack {
                            reservation,
                            kind: TrackKind::Instrument,
                            name: TrackKind::DEFAULT_INSTRUMENT_NAME.to_owned(),
                        },
                        Command::InsertDevice {
                            track,
                            kind: DeviceKind::Instrument,
                            builtin_kind: 17,
                            index: 0,
                        },
                        Command::LoadFactoryMosaicPreset {
                            track,
                            chain: None,
                            preset: preset.clone(),
                        },
                        Command::CreateMidiClip {
                            track,
                            start_beat: 0.0,
                            length_beats: 4.0,
                        },
                    ],
                )
            }
        };
        target
            .snapshot
            .preview(&commands)
            .ok()
            .map(|preview| (preview, track))
    });
    Ok((preset, preview))
}

#[cfg(test)]
pub(super) fn prepare(
    program: &str,
    paths: &[PathBuf],
    progress: &Progress,
) -> Result<PreparedFactoryMosaicPreset, String> {
    prepare_with_preview(program, paths, None, progress).map(|(preset, _)| preset)
}

/// One sample across the whole keyboard, at the note its name gives (MosaicProgram.Single).
pub(crate) fn prepare_single(
    path: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<PreparedFactoryMosaicPreset, String> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let file_name = name(path);
    let program = format!(
        "mosaic 1\nname {}\nsource sample {}\ngroup name=Sample\nfile {}0\nzone f=0 root={}\n",
        ndms_mcp::mosaic_escape(&stem),
        ndms_mcp::mosaic_escape(&file_name),
        ndms_instruments::MOSAIC_SAMPLE_PREFIX,
        ndms_instruments::detect_root(&file_name).unwrap_or(60),
    );
    let program = ndms_instruments::mosaic_program_with_named_roots(&program, &[file_name]);
    let mut samples = SfzSamples::default();
    let file = open_sample(path).map_err(|error| format!("{} · {error}", name(path)))?;
    if !samples.add(file, cancelled)? {
        return Err(format!("{} cannot be read.", name(path)));
    }
    PreparedFactoryMosaicPreset::from_import(program, samples.into_files(), Vec::new())
        .map_err(|error| error.to_string())
}
