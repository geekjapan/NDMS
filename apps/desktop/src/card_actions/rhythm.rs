// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;

use eframe::egui::{Context, Id};
use ndms_session::{PreparedSampleTarget, Stamp, TrackId};

use super::{Completed, Desktop, decode_sample};

#[derive(Clone)]
pub(crate) enum Source {
    Browser(PathBuf),
    Files(Vec<PathBuf>),
}

#[derive(Clone)]
pub(super) struct Request {
    stamp: Stamp,
    track: TrackId,
    voice: u8,
    source: Source,
}

impl Request {
    fn key() -> Id {
        Id::new("rhythm-voice-sample")
    }

    pub(super) fn take(ctx: &Context) -> Option<Self> {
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

impl Desktop {
    pub(super) fn begin_rhythm_sample(
        &mut self,
        ctx: &Context,
        request: Request,
    ) -> Result<(), String> {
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
        let Request {
            stamp,
            track,
            voice,
            source,
        } = request;
        let assignment = session
            .prepare_sample_assignment(
                stamp,
                PreparedSampleTarget::RhythmVoice { track, voice },
                60,
                &format!("Sample {}", usize::from(voice) + 1),
            )
            .map_err(|error| error.to_string())?;
        if let Source::Browser(path) = &source
            && !self.browser.in_approved_folder(path)
        {
            return Err("The sample is outside its approved folder.".into());
        }
        self.start_card_job(ctx, false, move || {
            let asset = match source {
                Source::Browser(path) => {
                    let canonical = path.canonicalize().map_err(|error| error.to_string())?;
                    if canonical != path {
                        return Err("The sample is outside its approved folder.".into());
                    }
                    decode_sample(&path)?
                }
                Source::Files(paths) => {
                    let mut result = Err("Choose a WAV, AIFF, FLAC or MP3 file.".to_owned());
                    for path in paths {
                        result = decode_sample(&path);
                        if result.is_ok() {
                            break;
                        }
                    }
                    result?
                }
            };
            let (edit, _) = assignment
                .prepare(asset)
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
