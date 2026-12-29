// SPDX-License-Identifier: AGPL-3.0-only
// Paste Bounced Audio follows Nota MainWindow.PasteBounced.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_export::{FreezeRenderer, bounce_range_with_progress};

use super::*;

pub(crate) struct BounceSource {
    pub tracks: Vec<TrackId>,
    pub beats: [f64; 2],
}

impl BounceSource {
    pub(crate) fn resolve(
        &self,
        session: &ProjectSession,
        target: TrackId,
    ) -> Result<TrackId, &'static str> {
        let rows = &session.document().manifest()["tracks"];
        let mut tracks = self
            .tracks
            .iter()
            .copied()
            .filter(|&id| session.track_index(id).is_some());
        let source = tracks
            .next()
            .ok_or("Select a time range on an audio or instrument track first.")?;
        if tracks.next().is_some() {
            return Err("Select a time range on just one track.");
        }
        let target_index = session
            .track_index(target)
            .filter(|&index| rows[index]["type"].as_i64().unwrap_or(0) == 0)
            .ok_or("Select an audio track for the bounced clip.")?;
        let row = &rows[target_index];
        if !row["frozenState"].is_null() || session.live_freeze_link(target).is_some() {
            return Err("Unfreeze the destination before pasting audio.");
        }
        Ok(source)
    }
}

struct Bounce {
    snapshot: CommandSnapshot,
    document: ProjectDocument,
    source: TrackId,
    row: usize,
    range: std::ops::Range<u64>,
    sample_rate: u32,
    target: TrackId,
    at: f64,
}

impl Bounce {
    fn render<R: FreezeRenderer>(
        self,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
        prepare: impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
    ) -> Result<EditPreview, Failure> {
        let audio = bounce_range_with_progress(
            &self.document,
            self.row,
            self.range,
            self.sample_rate,
            cancel,
            prepare,
            |completed, total| {
                progress(Progress {
                    index: 0,
                    completed,
                    total,
                })
            },
        )?;
        check_cancel(cancel)?;
        let asset = PreparedAudio::stage(Arc::new(audio), 2).map_err(ExportError::from)?;
        check_cancel(cancel)?;
        self.snapshot
            .preview_bounced_audio(self.source, self.target, self.at, asset)
            .map_err(Failure::Edit)
    }
}

impl Desktop {
    pub(crate) fn paste_bounced(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        location: Option<(TrackId, f64)>,
    ) {
        let language = self.settings.preview().ui_language();
        let tr = |label: &'static str| language.text(label);
        let Some(workspace) = &self.workspace else {
            return;
        };
        let session = &workspace.session;
        if stamp != session.stamp() {
            self.status(tr("The project changed before the bounce."));
            return;
        }
        if let Some(reason) = self.freeze_availability().blocked(Edit::Freeze) {
            self.status(tr(reason));
            return;
        }
        let arrangement = &workspace.arrangement;
        let Some(selection) = &arrangement.bounce_source else {
            self.status(tr(
                "Select a time range on an audio or instrument track first.",
            ));
            return;
        };
        let Some((target, at)) =
            location.or_else(|| arrangement.selection.map(|s| (s.track, self.playback.beat)))
        else {
            self.status(tr("Select an audio track for the bounced clip."));
            return;
        };
        let source = match selection.resolve(session, target) {
            Ok(source) => source,
            Err(reason) => {
                self.status(tr(reason));
                return;
            }
        };
        let row = session.track_index(source).expect("resolved source");
        let [start, end] = selection.beats;
        let sample_rate = self
            .playback
            .active_render_sample_rate()
            .unwrap_or(song::EXPORT_RATE);
        let clock = &workspace.song.tempo;
        let frames =
            ((clock.seconds_at(end) - clock.seconds_at(start)) * f64::from(sample_rate)).ceil();
        if !(1.0..=PreparedAudio::MAX_VERIFIED_FRAMES as f64).contains(&frames) {
            self.status(tr("The bounce selection is empty or too long."));
            return;
        }
        let start = clock.beat_to_frame(start, sample_rate);
        let job = (|| {
            let plan = self.playback.freeze_plan(session)?;
            let bounce = Bounce {
                snapshot: session.command_snapshot(),
                document: session
                    .playback_document()
                    .map_err(|error| error.to_string())?
                    .into_owned(),
                source,
                row,
                range: start..start.saturating_add(frames as u64),
                sample_rate,
                target,
                at: at.max(0.),
            };
            Job::start(
                ctx,
                stamp,
                Operation::Paste(target),
                1,
                move |cancel, progress| {
                    check_cancel(cancel)?;
                    let plan = plan(&bounce.document).map_err(ExportError::Encoding)?;
                    if bounce.document.manifest()["tracks"][row]["frozenState"].is_null() {
                        plan.validate_freeze_track(&bounce.document, row)
                            .map_err(Failure::Blocked)?;
                    }
                    if plan.is_active() {
                        #[cfg(any(
                            unix,
                            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                        ))]
                        return bounce.render(cancel, progress, |doc, rate| {
                            plan.prepare_capture(doc, rate, cancel)
                        });
                        #[cfg(not(any(
                            unix,
                            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                        )))]
                        return Err(Failure::Blocked(
                            "Offline plug-in rendering is unavailable on this platform.",
                        ));
                    }
                    bounce.render(cancel, progress, |doc, rate| {
                        plan.prepare_custom_offline(doc, rate)
                    })
                },
            )
            .map_err(|error| error.to_string())
        })();
        match job {
            Ok(job) => {
                self.freeze = Some(job);
                self.status(tr("Bouncing audio…"));
                ctx.request_repaint();
            }
            Err(error) => self.error(tr("Could not paste bounced audio"), error),
        }
    }
}
