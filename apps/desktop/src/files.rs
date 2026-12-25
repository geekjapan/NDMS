// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::Context;
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;

use crate::song::EXPORT_RATE;

pub fn initial_path() -> Result<Option<PathBuf>, String> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_deref() == Some(std::ffi::OsStr::new("--help")) {
        println!(
            "Usage: ndms-desktop [PROJECT.nota]\n\nSet NDMS_DESKTOP_STATE_DIR to use a separate directory for recent projects and crash recovery."
        );
        std::process::exit(0);
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!("ndms-desktop {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    if args.next().is_some() {
        return Err("Usage: ndms-desktop [PROJECT.nota]".into());
    }
    Ok(first.map(PathBuf::from))
}

pub fn title(path: &Path) -> String {
    path.file_stem()
        .filter(|name| !name.is_empty())
        .map_or_else(
            || "Untitled".into(),
            |name| name.to_string_lossy().into_owned(),
        )
}

pub fn pick_bundle(parent: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title("Open a Nota project");
    if let Some(parent) = parent {
        dialog = dialog.set_directory(parent);
    }
    #[cfg(target_os = "macos")]
    let picked = dialog.pick_file_or_folder();
    #[cfg(not(target_os = "macos"))]
    let picked = dialog.pick_folder();
    picked.map(bundle_from_path)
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

pub fn choose_destination(
    title: &str,
    suggestion: &str,
    extension: &str,
    parent: Option<&Path>,
) -> Option<PathBuf> {
    let description = if extension == "nota" {
        "Nota project bundle"
    } else {
        "Stereo WAV"
    };
    let mut dialog = rfd::FileDialog::new()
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

pub type ExportResult = Result<PathBuf, String>;

pub fn start_export(
    ctx: &Context,
    document: &ProjectDocument,
    destination: PathBuf,
) -> mpsc::Receiver<ExportResult> {
    let (sender, incoming) = mpsc::channel();
    let document = document.clone();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = export(&document, &destination).map(|()| destination);
        if sender.send(result).is_ok() {
            ctx.request_repaint();
        }
    });
    incoming
}

fn export(document: &ProjectDocument, destination: &Path) -> Result<(), String> {
    let mut engine = Renderer::prepare(document, EXPORT_RATE).map_err(|error| error.to_string())?;
    let frame_count =
        usize::try_from(engine.duration_frames()).map_err(|error| error.to_string())?;
    if frame_count == 0 {
        return Err("The arrangement has no rendered audio.".into());
    }
    let mut rendered = 0;
    let mut next = 0;
    let mut filled = 0;
    let mut block = [[0.0; 2]; 512];
    let frames = std::iter::from_fn(move || {
        if next == filled {
            filled = (frame_count - rendered).min(block.len());
            if filled == 0 {
                return None;
            }
            engine.process(&mut block[..filled]);
            rendered += filled;
            next = 0;
        }
        let frame = block[next];
        next += 1;
        Some(frame)
    });
    Audio::write_wav_frames(destination, EXPORT_RATE, frame_count, frames)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        export(&document, &output)?;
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
}
