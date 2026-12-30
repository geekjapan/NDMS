// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use eframe::egui::Context;
use ndms_export::{ExportError, ExportOptions, ExportProgress, ExportReport};
use ndms_project::ProjectDocument;

use crate::custom_devices::export::Destination;
use crate::settings::Language;

pub(crate) fn save_copy(
    document: &ProjectDocument,
    destination: &Path,
    record_version: bool,
) -> Result<ProjectDocument, String> {
    if record_version {
        ndms_history::save_version(document, destination, None).map_err(|error| error.to_string())
    } else {
        ndms_storage::save_as(document, destination).map_err(|error| error.to_string())
    }
}

pub fn initial_path() -> Result<(Option<PathBuf>, bool), String> {
    parse_initial_path(std::env::args_os().skip(1))
}

fn parse_initial_path(
    mut args: impl ExactSizeIterator<Item = std::ffi::OsString>,
) -> Result<(Option<PathBuf>, bool), String> {
    let mut safe = false;
    let mut path = None;
    const USAGE: &str = "Usage: ndms-desktop [--safe-graphics] [PROJECT.nota]";
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some(flag) if flag.eq_ignore_ascii_case("--safe-graphics") => safe = true,
            Some("--help") => {
                println!(
                    "{USAGE}\n\n--safe-graphics (or NOTA_SAFE_GRAPHICS=1 or NDMS_SAFE_GRAPHICS=1) draws with the CPU for this launch. Linux requires X11 or XWayland.\n\nSet NDMS_DESKTOP_STATE_DIR to keep settings, logs, autosaves and recovery in a separate directory.\n\nSet NDMS_NO_AUDIO_DEVICE=1 to play silently without opening an audio device, unless you connect one in Audio and MIDI devices.\n\nSet NDMS_NO_MIDI_DEVICE=1 to leave MIDI inputs closed until one is switched on in Audio and MIDI devices."
                );
                std::process::exit(0);
            }
            Some("--version") => {
                println!("ndms-desktop {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            Some("--") if path.is_none() && args.len() == 1 => {
                path = args.next().map(PathBuf::from);
            }
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => return Err(USAGE.into()),
        }
    }
    Ok((path, safe))
}

pub fn title(path: &Path) -> String {
    path.file_stem()
        .filter(|name| !name.is_empty())
        .map_or_else(
            || "Untitled".into(),
            |name| name.to_string_lossy().into_owned(),
        )
}

pub fn pick_bundle(parent: Option<&Path>, language: Language) -> Option<PathBuf> {
    let mut dialog =
        crate::chooser::FileDialog::new().set_title(language.text("Open a Nota project"));
    if let Some(parent) = parent {
        dialog = dialog.set_directory(parent);
    }
    #[cfg(target_os = "macos")]
    let picked = dialog.pick_file_or_folder();
    #[cfg(not(target_os = "macos"))]
    let picked = dialog.pick_folder();
    picked.map(bundle_from_path)
}

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub fn pick_plugin_binary(format: ndms_plugins::BinaryFormat) -> Option<PathBuf> {
    use ndms_plugins::BinaryFormat;

    let title = match format {
        BinaryFormat::Au => "Choose an Audio Unit plug-in",
        BinaryFormat::Vst2 => "Choose a VST2 plug-in",
        BinaryFormat::Vst3 => "Choose a VST3 plug-in",
    };
    let dialog = crate::chooser::FileDialog::new().set_title(title);
    #[cfg(target_os = "macos")]
    return dialog.pick_file_or_folder();
    #[cfg(not(target_os = "macos"))]
    match format {
        BinaryFormat::Au => None,
        BinaryFormat::Vst2 => dialog
            .add_filter("VST2", &[if cfg!(windows) { "dll" } else { "so" }])
            .pick_file(),
        BinaryFormat::Vst3 => dialog.pick_folder(),
    }
}

pub fn bundle_from_path(path: PathBuf) -> PathBuf {
    if path.file_name().is_some_and(|name| name == "project.json") {
        let parent = path.parent().expect("a filename has a parent");
        return if parent.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            parent.to_path_buf()
        };
    }
    path
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_DESTINATION: std::cell::RefCell<Option<PathBuf>> = const {
        std::cell::RefCell::new(None)
    };
    /// The name that the last file dialog offered.
    pub(crate) static TEST_SUGGESTION: std::cell::RefCell<String> = const {
        std::cell::RefCell::new(String::new())
    };
}

pub fn choose_destination(
    title: &str,
    suggestion: &str,
    extension: &str,
    parent: Option<&Path>,
) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(path) = TEST_DESTINATION.with_borrow_mut(Option::take) {
        TEST_SUGGESTION.set(format!("{suggestion}.{extension}"));
        return Some(path);
    }
    let description = match extension {
        "nota" => "Nota project bundle",
        "wav" => "WAV",
        "flac" => "Stereo FLAC",
        "mp3" => "Stereo MP3",
        _ => "Export file",
    };
    let mut dialog = crate::chooser::FileDialog::new()
        .set_title(title)
        .set_can_create_directories(true)
        .set_file_name(format!("{suggestion}.{extension}"))
        .add_filter(description, &[extension]);
    if let Some(parent) = parent {
        dialog = dialog.set_directory(parent);
    }
    dialog.save_file().map(|mut path| {
        if !path
            .extension()
            .is_some_and(|actual| actual.eq_ignore_ascii_case(extension))
        {
            let filename = path.file_name().unwrap_or_default().to_os_string();
            let mut with_extension = filename;
            with_extension.push(format!(".{extension}"));
            path.set_file_name(with_extension);
        }
        path
    })
}

pub fn choose_stems_destination(
    name: &str,
    parent: Option<&Path>,
    language: Language,
) -> Option<PathBuf> {
    if !name.is_empty() && !valid_folder_name(name) {
        return None;
    }
    #[cfg(test)]
    if let Some(path) = TEST_DESTINATION.with_borrow_mut(Option::take) {
        return Some(path);
    }
    let title = if name.is_empty() {
        language.text("Choose a folder for the stems")
    } else {
        language.text("Choose a parent folder for the stems")
    };
    let mut dialog = crate::chooser::FileDialog::new()
        .set_title(title)
        .set_can_create_directories(true);
    if let Some(parent) = parent {
        dialog = dialog.set_directory(parent);
    }
    let folder = dialog.pick_folder()?;
    Some(if name.is_empty() {
        folder
    } else {
        folder.join(name)
    })
}

pub fn valid_folder_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && !name.contains(['/', '\\', '\0'])
        && matches!(
            Path::new(name).components().next(),
            Some(std::path::Component::Normal(_))
        )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportMode {
    #[default]
    Mix,
    Stems,
}

impl ExportMode {
    pub(crate) fn write_with<R: ndms_export::ExportRenderer>(
        self,
        document: &ProjectDocument,
        destination: &Destination,
        options: &ExportOptions,
        cancel: &AtomicBool,
        prepare: impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
        progress: impl FnMut(ExportProgress),
    ) -> Result<ExportReport, ExportError> {
        let target = destination.path();
        match self {
            Self::Mix if destination.replaces() => destination.publish(
                |file| {
                    ndms_export::write_mix_with_progress(
                        document, file, target, options, cancel, prepare, progress,
                    )
                },
                |message| ExportError::Io(std::io::Error::other(message)),
            ),
            Self::Mix => ndms_export::export_mix_with_progress(
                document, target, options, cancel, prepare, progress,
            ),
            Self::Stems => ndms_export::export_stems_with_progress(
                document, target, options, cancel, prepare, progress,
            ),
        }
    }

    #[cfg(test)]
    pub fn write(
        self,
        document: &ProjectDocument,
        target: &Path,
        options: &ExportOptions,
        cancel: &AtomicBool,
    ) -> Result<ExportReport, ExportError> {
        match self {
            Self::Mix => ndms_export::export_mix(document, target, options, cancel),
            Self::Stems => ndms_export::export_stems(document, target, options, cancel),
        }
    }
}

pub struct ExportJob {
    pub destination: PathBuf,
    pub mode: ExportMode,
    cancel: Arc<AtomicBool>,
    /// The latest step and the share of the export done, which holds while the next stem loads.
    progress: Arc<Mutex<(ExportProgress, Option<f32>)>>,
    incoming: mpsc::Receiver<Result<ExportReport, ExportError>>,
}

impl ExportJob {
    pub fn start(
        ctx: &Context,
        document: &ProjectDocument,
        destination: impl Into<Destination>,
        mode: ExportMode,
        options: ExportOptions,
        hosted: Option<crate::playback::HostedPlan>,
    ) -> std::io::Result<Self> {
        let destination = destination.into();
        let (sender, incoming) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Self {
            destination: destination.path().to_owned(),
            mode,
            cancel,
            progress: Arc::new(Mutex::new((ExportProgress::Preparing, None))),
            incoming,
        };
        let worker_cancel = job.cancel.clone();
        let worker_progress = job.progress.clone();
        let document = document.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("ndms-export".into())
            .spawn(move || {
                let progress = |value: ExportProgress| {
                    if let Ok(mut latest) = worker_progress.lock() {
                        let overall = value.overall(options.normalize);
                        *latest = (value, overall.map(|share| share as f32).or(latest.1));
                    }
                };
                let result = match hosted {
                    Some(plan)
                        if !plan.is_active() && (plan.has_custom() || plan.streams_wav()) =>
                    {
                        mode.write_with(
                            &document,
                            &destination,
                            &options,
                            &worker_cancel,
                            |doc, rate| plan.prepare_custom_offline(doc, rate),
                            progress,
                        )
                    }
                    Some(plan) if plan.is_active() => {
                        #[cfg(any(
                            unix,
                            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                        ))]
                        {
                            mode.write_with(
                                &document,
                                &destination,
                                &options,
                                &worker_cancel,
                                |doc, rate| plan.prepare_offline(doc, rate, &worker_cancel),
                                progress,
                            )
                        }
                        #[cfg(not(any(
                            unix,
                            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                        )))]
                        {
                            Err(ExportError::Invalid(
                                "Hosted plug-in export is unavailable on this platform.",
                            ))
                        }
                    }
                    _ => mode.write_with(
                        &document,
                        &destination,
                        &options,
                        &worker_cancel,
                        |doc, rate| Ok(ndms_engine::Renderer::prepare(doc, rate)?),
                        progress,
                    ),
                };
                let _ = sender.send(result);
                ctx.request_repaint();
            })?;
        Ok(job)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    pub fn cancelling(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub fn progress(&self) -> (ExportProgress, Option<f32>) {
        self.progress
            .lock()
            .map_or((ExportProgress::Preparing, None), |latest| *latest)
    }

    pub fn poll(&self) -> Option<Result<ExportReport, ExportError>> {
        match self.incoming.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(ExportError::Io(
                std::io::Error::other("The render worker stopped."),
            ))),
        }
    }
}

impl Drop for ExportJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::song::EXPORT_RATE;
    use ndms_media::Audio;

    #[test]
    fn disk_export_matches_normalized_memory_mix_and_stems_across_pages()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let bundle = fixture.path().join("Stream.nota");
        std::fs::create_dir(&bundle)?;
        let mut sample = Audio {
            sample_rate: EXPORT_RATE,
            frames: vec![[0.; 2]; 160_427],
        };
        for i in [217, 8191, 8192, 65536, 131071, 160426] {
            sample.frames[i] = [0.25, -0.125];
        }
        sample.write_wav(&bundle.join("stream.wav"))?;
        std::fs::write(
            bundle.join("project.json"),
            r#"{"formatVersion":39,"transport":{"bpm":120},"tracks":[{"name":"Pulses","volume":0.4,"audioClips":[{"sample":"stream.wav"}]}]}"#,
        )?;
        let session = ndms_session::ProjectSession::new(ProjectDocument::open(&bundle)?);
        let mut playback = crate::playback::Playback::default();
        playback.set_streaming(true);
        let plan = playback.hosted_plan(&session)?;
        assert!(plan.streams_wav());
        let options = ExportOptions {
            normalize: true,
            ..Default::default()
        };
        for mode in [ExportMode::Mix, ExportMode::Stems] {
            let export = |label, plan| -> Result<_, Box<dyn std::error::Error>> {
                let job = ExportJob::start(
                    &Context::default(),
                    session.document(),
                    fixture.path().join(format!("{mode:?}-{label}.wav")),
                    mode,
                    options.clone(),
                    plan,
                )?;
                Ok(job
                    .incoming
                    .recv_timeout(std::time::Duration::from_secs(30))??)
            };
            let expected = export("memory", None)?;
            let streamed = export("disk", Some(plan.clone()))?;
            assert_eq!(expected.frames, sample.frames.len() as u64);
            assert_eq!(streamed.frames, expected.frames);
            assert!(expected.gain > 1.0);
            assert_eq!(streamed.gain, expected.gain);
            assert_eq!(expected.files.len(), 1);
            assert_eq!(streamed.files.len(), 1);
            assert!(std::fs::read(&expected.files[0])? == std::fs::read(&streamed.files[0])?);
        }
        Ok(())
    }

    #[test]
    fn desktop_export_uses_the_session_gain_and_stereo_frames()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = tempfile::tempdir()?;
        let bundle = fixture.path().join("Input.nota");
        std::fs::create_dir(&bundle)?;
        let mut sample = Audio {
            sample_rate: EXPORT_RATE,
            frames: vec![[0.0; 2]; 2048],
        };
        sample.frames[257] = [0.25, -0.5];
        sample.write_wav(&bundle.join("input.wav"))?;
        std::fs::write(
            bundle.join("project.json"),
            r#"{"formatVersion":39,"transport":{"bpm":120},"mixer":{"panLaw":"balance","panLawLegacy":false},"tracks":[{"volume":0.25,"audioClips":[{"sample":"input.wav"}]}]}"#,
        )?;
        let document = ProjectDocument::open(&bundle)?;
        let output = fixture.path().join("output.wav");
        let complete = AtomicBool::new(false);
        let report =
            ExportMode::Mix.write(&document, &output, &ExportOptions::default(), &complete)?;
        assert_eq!(report.frames, 2048);
        let cancel = AtomicBool::new(true);
        let existing = std::fs::read(&output)?;
        assert!(matches!(
            ExportMode::Mix.write(&document, &output, &ExportOptions::default(), &cancel),
            Err(ExportError::Cancelled)
        ));
        assert_eq!(std::fs::read(&output)?, existing);
        let rendered = Audio::read(&output)?;
        assert_eq!(rendered.sample_rate, EXPORT_RATE);
        assert_eq!(rendered.frames.len(), 2048);
        let centered_gain = 0.25 * std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(
            rendered.frames[257],
            [0.25 * centered_gain, -0.5 * centered_gain]
        );
        assert!(
            rendered.frames[..257]
                .iter()
                .all(|frame| *frame == [0.0; 2])
        );
        for format in [
            ndms_export::ExportFormat::Flac24,
            ndms_export::ExportFormat::Mp3,
        ] {
            let options = ExportOptions {
                format,
                ..ExportOptions::default()
            };
            let stem_path = fixture.path().join(format!("stems-{}", format.extension()));
            let report = ExportMode::Stems.write(&document, &stem_path, &options, &complete)?;
            assert_eq!(report.files.len(), 1);
            let (decoded, _) = ndms_import::decode(&report.files[0])?;
            assert_eq!(decoded.sample_rate, EXPORT_RATE);
            assert!(decoded.frames.iter().any(|frame| frame[0] != 0.0));
            if format == ndms_export::ExportFormat::Flac24 {
                assert_eq!(decoded.frames.len(), 2048);
            }
        }
        Ok(())
    }

    #[test]
    fn bundle_can_be_passed_as_a_manifest_or_directory() {
        assert_eq!(
            bundle_from_path("a.nota/project.json".into()),
            PathBuf::from("a.nota")
        );
        assert_eq!(bundle_from_path("a.nota".into()), PathBuf::from("a.nota"));
        assert_eq!(bundle_from_path("project.json".into()), PathBuf::from("."));
    }

    #[test]
    fn f2119_safe_switch_ignores_case_and_respects_the_path_separator() {
        let (path, safe) = parse_initial_path(
            ["--SAFE-Graphics", "--", "--draft.nota"]
                .map(Into::into)
                .into_iter(),
        )
        .unwrap();
        assert!(safe);
        assert_eq!(path, Some(PathBuf::from("--draft.nota")));
        assert_eq!(
            parse_initial_path(["--", "--safe-graphics"].map(Into::into).into_iter()).unwrap(),
            (Some(PathBuf::from("--safe-graphics")), false)
        );
    }
}
