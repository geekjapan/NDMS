// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MainWindow.AudioImport.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use ndms_import::{ImportError, ImportProgress, StagedImport};

#[derive(Clone, Default)]
pub(crate) struct ImportPreview {
    pub duration_seconds: Option<f64>,
    pub fraction: Option<f32>,
    pub peak_count: f64,
    pub peaks: Arc<[[f32; 2]]>,
}

impl From<ImportProgress<'_>> for ImportPreview {
    fn from(tick: ImportProgress<'_>) -> Self {
        let frames = tick.source.frames.unwrap_or(tick.decoded);
        Self {
            duration_seconds: (frames > 0)
                .then(|| frames as f64 / f64::from(tick.source.sample_rate)),
            fraction: tick
                .source
                .frames
                .and_then(|total| crate::operation_progress::fraction(tick.decoded, total)),
            peak_count: frames as f64 / tick.frames_per_peak,
            peaks: Arc::from(tick.peaks),
        }
    }
}

pub(super) fn stage(
    source: &Path,
    root: &Path,
    library_root: Option<&Path>,
    pending: Weak<Mutex<ImportPreview>>,
) -> Result<StagedImport, ImportError> {
    let mut last_waveform: Option<Instant> = None;
    let staged = ndms_import::stage_library_sample(source, root, library_root, |tick| {
        let progress = pending
            .upgrade()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::Interrupted))?;
        if tick.source.frames != Some(tick.decoded)
            && last_waveform.is_some_and(|last| last.elapsed() < Duration::from_millis(50))
        {
            return Ok(());
        }
        if tick.decoded > 0 {
            last_waveform = Some(Instant::now());
        }
        let preview = ImportPreview::from(tick);
        *progress.lock().unwrap() = preview;
        Ok(())
    })?;
    if pending.strong_count() == 0 {
        return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
    }
    Ok(staged)
}
