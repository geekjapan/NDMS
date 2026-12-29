// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;

use eframe::egui::{Context, Id};
use ndms_session::{PreparedSampleTarget, Stamp, TrackId};

use super::{Completed, Desktop, decode_sample};

#[derive(Clone)]
pub(crate) enum Source {
    Choose(&'static str),
    Browser(PathBuf),
    Files(Vec<PathBuf>),
}

#[derive(Clone)]
struct Request {
    stamp: Stamp,
    track: TrackId,
    voice: u8,
    source: Source,
}

impl Request {
    fn key() -> Id {
        Id::new("rhythm-voice-sample")
    }

    fn take(ctx: &Context) -> Option<Self> {
        ctx.data_mut(|data| data.remove_temp::<Option<Self>>(Self::key()).flatten())
    }
}

impl Source {
    pub(crate) fn enqueue(self, ctx: &Context, stamp: Stamp, track: TrackId, voice: u8) {
        let request = Request {
            stamp,
            track,
            voice,
            source: self,
        };
        ctx.data_mut(|data| data.insert_temp(Request::key(), Some(request)));
        ctx.request_repaint();
    }
}

pub(super) fn choose(voice: &str) -> Option<PathBuf> {
    crate::chooser::FileDialog::new()
        .set_title(format!("Load a sample into {voice}"))
        .add_filter("Audio", crate::browser::AUDIO_EXTENSIONS)
        .pick_file()
}

impl Desktop {
    pub(crate) fn begin_rhythm_sample(
        &mut self,
        ctx: &Context,
        pick: impl FnOnce(&str) -> Option<PathBuf>,
    ) -> Result<(), String> {
        let Some(Request {
            stamp,
            track,
            voice,
            source,
        }) = Request::take(ctx)
        else {
            return Ok(());
        };
        self.check_card_file_edit()?;
        if self.card_job.is_some()
            || self.strata_capture.is_some()
            || self.browser.importing_audio()
        {
            return Err("Another audio file is still being processed.".into());
        }
        let session = &self
            .workspace
            .as_ref()
            .ok_or("The project has closed.")?
            .session;
        let assignment = session
            .prepare_sample_assignment(
                stamp,
                PreparedSampleTarget::RhythmVoice { track, voice },
                60,
                &format!("Sample {}", usize::from(voice) + 1),
            )
            .map_err(|error| error.to_string())?;
        let from_browser = matches!(source, Source::Browser(_));
        let paths = match source {
            Source::Choose(name) => {
                let Some(path) = pick(name) else {
                    return Ok(());
                };
                vec![path]
            }
            Source::Browser(path) => {
                if !self.browser.in_approved_folder(&path) {
                    return Err("The sample is outside its approved folder.".into());
                }
                vec![path]
            }
            Source::Files(paths) => paths,
        };
        self.start_card_job(ctx, false, move || {
            let mut result = Err("Choose a WAV, AIFF, FLAC or MP3 file.".to_owned());
            for path in paths {
                if from_browser && path.canonicalize().map_err(|error| error.to_string())? != path {
                    return Err("The sample is outside its approved folder.".into());
                }
                result = decode_sample(&path);
                if result.is_ok() {
                    break;
                }
            }
            let (edit, _) = assignment
                .prepare(result?)
                .map_err(|error| error.to_string())?;
            Ok(Completed::Edit {
                expected: stamp,
                applied_to: None,
                label: "Rhythm sample",
                edit: Box::new(edit),
            })
        })?;
        self.status("Preparing the Rhythm sample…");
        Ok(())
    }
}
