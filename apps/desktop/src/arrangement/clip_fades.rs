// SPDX-License-Identifier: AGPL-3.0-only
// Join fades follow Nota ArrangementView.FadeSelectedSplits at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::{
    Arrangement, ClipContent, ClipTarget, Command, ProjectSession, Song, audio_view, clip_document,
    clip_id,
};

impl Arrangement {
    pub(crate) fn fade_selected_splits(
        &self,
        session: &ProjectSession,
        song: &Song,
    ) -> Vec<Command> {
        if self.time_range.is_some() {
            return Vec::new();
        }
        commands(session, song, &self.selected_scope(session, song))
    }
}

pub(super) fn commands(
    session: &ProjectSession,
    song: &Song,
    selection: &[ClipTarget<'_>],
) -> Vec<Command> {
    let mut edits = Vec::new();
    for track in &song.tracks {
        let picked: std::collections::BTreeSet<_> = selection
            .iter()
            .filter(|item| item.track.id == track.id)
            .map(|item| item.id)
            .collect();
        if picked.is_empty() {
            continue;
        }
        let mut clips: Vec<_> = track
            .clips
            .iter()
            .enumerate()
            .filter(|(_, clip)| {
                matches!(clip.content, ClipContent::Audio { .. }) && clip.end > clip.start
            })
            .filter_map(|(index, clip)| {
                Some(ClipTarget {
                    id: clip_id(session, track, index)?,
                    index,
                    track,
                    clip,
                    partner: false,
                })
            })
            .collect();
        clips.sort_by(|a, b| a.clip.start.total_cmp(&b.clip.start));
        let touches = |left: ClipTarget<'_>, right: ClipTarget<'_>| {
            (picked.contains(&left.id) || picked.contains(&right.id))
                && (left.clip.end - right.clip.start).abs() < 1e-4
        };
        for (i, target) in clips.iter().copied().enumerate() {
            let length = target.clip.end - target.clip.start;
            let current = audio_view::read_adsr(clip_document(session, track, target.index));
            let mut adsr = current;
            let fade = |beat, reserved: f64| {
                (0.004 * song.tempo.bpm_at(beat) / 60.0)
                    .min(length * 0.5)
                    .min((length - reserved).max(0.0))
            };
            if i > 0 && touches(clips[i - 1], target) {
                let attack = fade(target.clip.start, adsr.decay + adsr.release);
                if attack > adsr.attack + 1e-12 {
                    adsr.attack = attack;
                    adsr.attack_curve = 0.0;
                }
            }
            if let Some(&right) = clips.get(i + 1)
                && touches(target, right)
            {
                let release = fade(right.clip.start, adsr.attack + adsr.decay);
                if release > adsr.release + 1e-12 {
                    adsr.release = release;
                    adsr.release_curve = 0.0;
                }
            }
            if adsr != current {
                edits.push(Command::SetAudioClipAdsr {
                    clip: target.id,
                    adsr,
                });
            }
        }
    }
    edits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::song::Assets;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[test]
    fn fade_selected_splits_preserves_long_fades_and_undo_restores_both_sides() {
        let doc = ProjectDocument::new();
        let audio = |start: f64, adsr| {
            json!({"sample":"samples/synthetic.wav","startBeat":start,
                "lengthFrames":48000,"sourceSampleRate":48000,"adsr":adsr})
        };
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = json!([
            {"type":0, "audioClips":[
                audio(2.0, json!({"attack":0.25,"attackCurve":0.75})),
                audio(0.0, json!(null)),
                audio(4.0, json!(null)),
                audio(6.5, json!(null))
            ]},
            {"type":1, "midiClips":[{"startBeat":0.0,"lengthBeats":2.0}]}
        ]);
        let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let mut assets = Assets::empty(false);
        assets.waveforms.insert(
            "samples/synthetic.wav".into(),
            Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
                ndms_media::Audio {
                    sample_rate: 48_000,
                    frames: vec![[0.0; 2]; 48_000],
                },
            ))),
        );
        let song = Song::read(&session, &assets);
        let arrangement = Arrangement {
            selection: Some(super::super::Selection {
                track: song.tracks[0].id,
                clip: Some(0),
            }),
            ..Default::default()
        };
        let commands = arrangement.fade_selected_splits(&session, &song);
        assert_eq!(commands.len(), 3, "{commands:?}");
        let original = session.document().manifest().clone();
        session.apply(session.stamp(), &commands).unwrap();
        let clips = &session.document().manifest()["tracks"][0]["audioClips"];
        assert_eq!(clips[0]["adsr"]["attack"], 0.25);
        assert_eq!(clips[0]["adsr"]["attackCurve"], 0.75);
        assert_eq!(clips[0]["adsr"]["release"], 0.008);
        assert_eq!(clips[1]["adsr"]["release"], 0.008);
        assert_eq!(clips[2]["adsr"]["attack"], 0.008);
        assert!(clips[3]["adsr"].is_null());
        assert!(arrangement.fade_selected_splits(&session, &song).is_empty());
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
    }
}
