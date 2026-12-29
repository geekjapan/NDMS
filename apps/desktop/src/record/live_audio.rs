// SPDX-License-Identifier: AGPL-3.0-only
// The live take follows Nota's EngineRecording.cpp and ArrangementView.LaneControl.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::ops::Range;

use ndms_recording::{RecordingSpan, TakePreview, WaveChannel};
use ndms_session::{ProjectSession, TrackId};

use super::{Phase, RecordingState};

/// The audio that one Arrangement track has recorded so far.
#[derive(Clone)]
pub(crate) struct AudioTake {
    pub(crate) track: TrackId,
    pub(crate) rate: u32,
    preview: TakePreview,
    span: RecordingSpan,
}

impl RecordingState {
    pub(crate) fn audio_takes(&self, session: &ProjectSession) -> Vec<AudioTake> {
        match &self.phase {
            Phase::Capturing(capture) if self.active_slot.is_none() => {
                capture.arrangement_audio_previews(session)
            }
            _ => Vec::new(),
        }
    }
}

impl AudioTake {
    pub(super) fn new(
        session: &ProjectSession,
        preview: TakePreview,
        span: RecordingSpan,
        rate: u32,
    ) -> Option<Self> {
        Some(Self {
            track: session.track_id(preview.track())?,
            rate,
            preview,
            span,
        })
    }

    pub(crate) fn is_stereo(&self) -> bool {
        self.preview.is_stereo()
    }

    fn begin(&self) -> u64 {
        self.span.punch_in.unwrap_or(self.span.start)
    }

    fn region(&self) -> Option<Range<u64>> {
        let start = self
            .span
            .project_loop
            .map_or(self.begin(), |region| region.start_frame);
        Some(start..start.saturating_add(self.span.loop_frames?))
    }

    /// The timeline frames of the take's box. A loop take fills the loop from the start. A
    /// linear take grows by what was captured.
    pub(crate) fn frames(&self) -> Range<u64> {
        self.region().unwrap_or_else(|| {
            let begin = self.begin();
            begin..self.preview.wave_end().unwrap_or(begin)
        })
    }

    /// The lowest and the highest sample between two timeline frames. Behind the write
    /// position, a loop still shows the pass before. A part without a sample is silent.
    pub(crate) fn levels(&self, channel: WaveChannel, frames: Range<u64>) -> [f32; 2] {
        self.captured(channel, frames).unwrap_or_default()
    }

    fn captured(&self, channel: WaveChannel, frames: Range<u64>) -> Option<[f32; 2]> {
        let last = self.preview.wave_end()? - 1;
        let head = self.span.take_frame(last, true)?;
        let start = last - (head.frame - head.start);
        let next = head.frame + 1;
        let (from, to) = (frames.start.max(head.start), frames.end.min(next));
        let newest = (from < to).then(|| {
            let place = |frame: u64| start + (frame - head.start);
            let pass = start..u64::MAX;
            self.preview.levels(channel, place(from)..place(to), pass)
        });
        let older = || {
            let length = self.span.loop_frames.filter(|_| head.index > 0)?;
            let before = start.saturating_sub(length);
            let from = frames.start.max(next);
            // Every pass but the first starts where the loop does.
            let place = |frame: u64| start.checked_add(frame - head.start)?.checked_sub(length);
            let part = (from < frames.end).then_some(place(from)?..place(frames.end)?)?;
            self.preview.levels(channel, part, before..start)
        };
        match (newest.flatten(), older()) {
            (Some(a), Some(b)) => Some([a[0].min(b[0]), a[1].max(b[1])]),
            (a, b) => a.or(b),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::record::Capture;
    use ndms_project::ProjectDocument;
    use ndms_recording::{AudioInput, ProjectLoop};
    use serde_json::json;
    use std::time::{Duration, Instant};

    /// Synthetic input for the audio lanes of a take. Lane 0 records track 0, and so on.
    pub(crate) struct Feed {
        inputs: Vec<AudioInput>,
        _folder: tempfile::TempDir,
    }

    impl Feed {
        pub(crate) fn start(
            session: &ProjectSession,
            span: RecordingSpan,
            channels: &[u16],
        ) -> (RecordingState, Self) {
            let folder = tempfile::tempdir().unwrap();
            let lanes: Vec<_> = channels.iter().copied().enumerate().collect();
            let (capture, inputs) =
                Capture::synthetic_audio_preview(folder.path(), session, span, &lanes);
            let state = RecordingState {
                phase: Phase::Capturing(Box::new(capture)),
                ..RecordingState::default()
            };
            let feed = Self {
                inputs,
                _folder: folder,
            };
            (state, feed)
        }

        /// Record `count` frames of one level and wait until the preview has them.
        pub(crate) fn push(
            &mut self,
            (state, session): (&RecordingState, &ProjectSession),
            lane: usize,
            start: u64,
            (level, count): ([f32; 2], usize),
        ) {
            let deadline = Instant::now() + Duration::from_secs(10);
            let wait = || {
                assert!(Instant::now() < deadline, "the journal writer stopped");
                std::thread::sleep(Duration::from_millis(1));
            };
            let generation = session.stamp().generation;
            let input = &mut self.inputs[lane];
            let mut at = start;
            for block in vec![level; count].chunks(4_096) {
                while input.available_frames() < block.len() {
                    wait();
                }
                assert_eq!(input.push(generation, at, block), block.len());
                at += block.len() as u64;
            }
            let shown = || Some(state.audio_takes(session).get(lane)?.preview.wave_end()? == at);
            while shown() != Some(true) {
                wait();
            }
        }
    }

    fn takes(state: &RecordingState, session: &ProjectSession) -> Vec<AudioTake> {
        // The writer can hold the previews for a moment.
        for _ in 0..1_000 {
            let takes = state.audio_takes(session);
            if !takes.is_empty() {
                return takes;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("no audio take");
    }

    /// Two audio tracks at 120 BPM and 48 kHz, so a beat has 24,000 frames.
    fn session() -> ProjectSession {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{"name":"One","type":0},{"name":"Two","type":0}]
            }))
            .unwrap();
        ProjectSession::new(document)
    }

    pub(crate) fn linear(start: u64) -> RecordingSpan {
        RecordingSpan {
            start,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        }
    }

    #[test]
    fn a_linear_take_grows_by_what_each_track_captured() {
        let session = session();
        let (mut state, mut feed) = Feed::start(&session, linear(48_000), &[2, 1]);
        assert_eq!(takes(&state, &session)[0].frames(), 48_000..48_000);
        feed.push((&state, &session), 0, 48_000, ([0.8, 0.2], 12_800));
        feed.push((&state, &session), 1, 48_000, ([0.5, 0.9], 6_400));
        let takes = takes(&state, &session);
        let track = |index| session.track_id(index).unwrap();
        assert_eq!([takes[0].track, takes[1].track], [track(0), track(1)]);
        assert_eq!(takes[0].frames(), 48_000..60_800);
        assert_eq!(takes[1].frames(), 48_000..54_400);
        assert!(takes[0].is_stereo() && !takes[1].is_stereo());
        let whole = 0..96_000;
        assert_eq!(takes[0].levels(WaveChannel::Left, whole.clone()), [0.8; 2]);
        assert_eq!(takes[0].levels(WaveChannel::Right, whole.clone()), [0.2; 2]);
        assert_eq!(takes[1].levels(WaveChannel::Mix, whole), [0.5; 2]);
        assert_eq!(takes[1].levels(WaveChannel::Mix, 54_400..60_000), [0.0; 2]);
        state.phase = Phase::Idle;
        assert!(state.audio_takes(&session).is_empty());
    }

    /// EngineRecording.cpp 176-244 and 355-398. The loop from beat 1 to 2 records from beat 1.5.
    #[test]
    fn a_loop_take_overwrites_the_pass_before_from_the_loop_start() {
        let span = RecordingSpan {
            loop_frames: Some(24_000),
            project_loop: Some(ProjectLoop {
                start_frame: 24_000,
                audio_first_frame: 36_000,
            }),
            ..linear(36_000)
        };
        let session = session();
        let (state, mut feed) = Feed::start(&session, span, &[2]);
        let take = || takes(&state, &session).remove(0);
        let left = |frames| take().levels(WaveChannel::Left, frames)[1];
        let mut push =
            |start, level, count| feed.push((&state, &session), 0, start, ([level; 2], count));
        push(36_000, 0.2, 6_400);
        assert_eq!(take().frames(), 24_000..48_000);
        assert_eq!(left(24_000..36_000), 0.0);
        assert_eq!(left(36_000..42_400), 0.2);
        assert_eq!(left(42_400..48_000), 0.0);
        push(42_400, 0.2, 5_600);
        push(48_000, 0.8, 6_400);
        assert_eq!(left(24_000..30_400), 0.8);
        assert_eq!(left(30_464..36_000), 0.0);
        assert_eq!(left(36_000..48_000), 0.2);
        // The next pass is quieter and replaces what it covers.
        push(54_400, 0.2, 17_600);
        push(72_000, 0.1, 3_200);
        assert_eq!(left(24_000..27_200), 0.1);
        assert_eq!(left(27_264..30_336), 0.8);
        assert_eq!(take().frames(), 24_000..48_000);
    }
}
