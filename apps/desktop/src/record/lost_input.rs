// SPDX-License-Identifier: AGPL-3.0-only
//! The input that a take lost on its way to disk. Nota ea4778c2 keeps the take's length with
//! silence and lands it (recording/EngineRecording.cpp 351-358). The journal keeps what arrived.

use std::ops::Range;

use ndms_recording::Recording;

use super::Origin;

/// The places that a message names before it only counts them.
const NAMED: usize = 4;

/// What was lost, how long it was and where in the take, or `None` for a complete recording.
pub(super) fn describe(origin: &Origin, recording: &Recording) -> Option<String> {
    let takes = recording.takes();
    let mut gaps: Vec<(usize, &Range<u64>, Vec<String>)> = Vec::new();
    for (index, take) in takes.iter().enumerate() {
        for audio in &take.audio {
            for gap in &audio.gaps {
                // Tracks on one input lose the same frames.
                let track = origin.track_title(audio.track);
                match (gaps.iter_mut()).find(|(take, range, _)| (*take, *range) == (index, gap)) {
                    Some((.., tracks)) => tracks.push(track),
                    None => gaps.push((index, gap, vec![track])),
                }
            }
        }
    }
    let rate = f64::from(recording.sample_rate());
    let mut places: Vec<_> = (gaps.iter().take(NAMED))
        .map(|(take, gap, tracks)| {
            let length = duration((gap.end - gap.start) as f64 / rate);
            let at = gap.start as f64 / rate;
            let take = if takes.len() > 1 {
                format!(" in take {}", take + 1)
            } else {
                String::new()
            };
            format!(
                "{length} at {}:{:06.3}{take} ({})",
                (at / 60.0) as u64,
                at % 60.0,
                tracks.join(", ")
            )
        })
        .collect();
    if gaps.len() > NAMED {
        places.push(format!("{} more", gaps.len() - NAMED));
    }
    let mut parts = Vec::new();
    if !places.is_empty() {
        parts.push(format!(
            "Lost input is silent in the take: {}.",
            places.join(", ")
        ));
    }
    if recording.stats().dropped_session_events > 0 {
        parts.push("Session transitions were lost, so only the inputs were added.".into());
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(format!(
        "Recovery journal: {}",
        recording.directory().display()
    ));
    Some(parts.join(" "))
}

fn duration(seconds: f64) -> String {
    if seconds < 1.0 {
        format!("{:.1} ms", seconds * 1_000.0)
    } else {
        format!("{seconds:.2} s")
    }
}
