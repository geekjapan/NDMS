// SPDX-License-Identifier: AGPL-3.0-only
// Expected edges were measured from Nota's own engine at ea4778c2 with the same drags.

use std::fs;

use serde_json::json;

use super::*;
use crate::song::Waveform;

const SAMPLE: &str = "samples/input.wav";

fn rising() -> Value {
    json!([{"beat":0.,"value":90.}, {"beat":1.,"value":90.,"curve":-0.4_f32},
        {"beat":5.,"value":163.}])
}

fn steep() -> Value {
    json!([{"beat":0.,"value":40.,"curve":0.9_f32}, {"beat":3.,"value":290.,"curve":-0.8_f32},
        {"beat":7.,"value":45.}])
}

/// `rising` after its beat 3 was mapped to 90 % of its time.
fn remapped() -> Value {
    let (first, second) = (111.425_796_508_789_06, 102.363_540_649_414_06);
    json!([{"beat":0.,"value":90.}, {"beat":1.,"value":90.}, {"beat":1.,"value":first},
        {"beat":3.,"value":first}, {"beat":3.,"value":second}, {"beat":5.,"value":second},
        {"beat":5.,"value":163.}])
}

/// The clip still follows `rising`, between these song seconds.
fn kept(from: f64, to: f64) -> Value {
    json!({"retainedTiming":{"originalStartBeat":0.25, "flatBpm":120.,
        "startSeconds":from, "endSeconds":to, "tempoPoints":rising()}})
}

fn warped() -> Value {
    json!({"warpEnabled":1, "warpMode":5, "warpBeats":6., "warpMarkers":[{"beat":0.,"src":0.},
        {"beat":1.8,"src":40_000.}, {"beat":6.,"src":96_000.}]})
}

struct Rig {
    _root: tempfile::TempDir,
    session: ProjectSession,
    assets: Assets,
}

impl Rig {
    /// Two seconds of synthetic audio at beat 0.25.
    fn new(lane: &Value, extra: &[Value]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("Edges.nota");
        fs::create_dir_all(project.join("samples")).unwrap();
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames: (0..96_000)
                .map(|frame| [(frame as f32 * 0.01).sin() * 0.25; 2])
                .collect(),
        };
        audio.write_wav(&project.join(SAMPLE)).unwrap();
        let mut clip = json!({"sample":SAMPLE, "startBeat":0.25});
        for fields in extra {
            let fields = fields.as_object().unwrap().clone();
            clip.as_object_mut().unwrap().extend(fields);
        }
        let manifest = json!({"formatVersion":39, "transport":{"bpm":120.},
            "master":{"automation":[{"target":6,"points":lane}]},
            "tracks":[{"type":0,"audioClips":[clip]}]});
        fs::write(project.join("project.json"), manifest.to_string()).unwrap();
        let session = ProjectSession::new(ndms_project::ProjectDocument::open(&project).unwrap());
        let mut assets = Assets::empty(false);
        let wave = std::sync::Arc::new(Waveform::from_audio(audio));
        assets.waveforms.insert(SAMPLE.into(), Ok(wave));
        Self {
            _root: root,
            session,
            assets,
        }
    }

    fn hold(&mut self, bpm: f64) {
        let stamp = self.session.stamp();
        self.session
            .apply_with_manual_tempo(stamp, &[Command::SetTempo { bpm }])
            .unwrap();
    }

    fn clip(&self) -> &Value {
        &self.session.document().manifest()["tracks"][0]["audioClips"][0]
    }

    /// Drag one edge to a beat. What the drag shows has to be what the project then holds.
    fn drag(&mut self, edge: TrimEdge, target: f64) {
        assert!(arrangement_trim_supported(self.clip()));
        let song = Song::read(&self.session, &self.assets);
        let track = &song.tracks[0];
        let trim = trim_clip(
            ClipTarget {
                id: clip_id(&self.session, track, 0).unwrap(),
                index: 0,
                track,
                clip: &track.clips[0],
                partner: false,
            },
            target,
            edge,
            &song,
            &self.assets,
            clip_document(&self.session, track, 0),
        )
        .unwrap();
        let shown = [trim.start, trim.end];
        self.session
            .apply(self.session.stamp(), &trim.commands)
            .unwrap();
        let song = Song::read(&self.session, &self.assets);
        let clip = &song.tracks[0].clips[0];
        near(clip.start, shown[0], 1e-9);
        near(clip.end, shown[1], 1e-9);
    }
}

#[track_caller]
fn near(got: f64, want: f64, tolerance: f64) {
    assert!((got - want).abs() <= tolerance, "{got} is not {want}");
}

#[track_caller]
fn region(clip: &Value, start: f64, offset: f64, frames: u64) {
    near(clip["startBeat"].as_f64().unwrap(), start, 1e-9);
    near(
        clip["sourceOffsetFrames"].as_f64().unwrap_or(0.),
        offset,
        1e-6,
    );
    // A clip that already plays the whole file has no explicit length.
    let length = clip["lengthFrames"].as_u64().unwrap_or(0);
    assert_eq!(if length == 0 { 96_000 } else { length }, frames);
}

#[test]
fn an_edge_follows_the_requested_beat_on_the_playing_clock() {
    use TrimEdge::{End, Start};
    let part = json!({"sourceOffsetFrames":20_000., "lengthFrames":50_000});
    let whole = json!({});
    let reversed = json!({"reversed":true});
    let pitched = json!({"pitchSemitones":5.});
    for (lane, extra, held, edge, target, [start, offset], frames) in [
        (
            rising(),
            vec![&whole],
            false,
            Start,
            0.9,
            [0.9, 20_800.],
            75_200,
        ),
        (
            rising(),
            vec![&whole],
            false,
            Start,
            0.05,
            [0.25, 0.],
            96_000,
        ),
        (rising(), vec![&whole], false, End, 1.55, [0.25, 0.], 41_446),
        (rising(), vec![&whole], false, End, 9., [0.25, 0.], 96_000),
        (
            rising(),
            vec![&reversed],
            false,
            Start,
            0.9,
            [0.9, 0.],
            75_200,
        ),
        (
            rising(),
            vec![&reversed],
            false,
            End,
            1.55,
            [0.25, 54_554.],
            41_446,
        ),
        (
            steep(),
            vec![&whole],
            false,
            Start,
            0.9,
            [0.9, 8_668.084_680_026],
            87_332,
        ),
        (
            steep(),
            vec![&reversed],
            false,
            Start,
            0.9,
            [0.9, 0.915_319_974],
            87_331,
        ),
        (
            steep(),
            vec![&reversed],
            false,
            End,
            1.55,
            [0.25, 80_535.],
            15_465,
        ),
        (
            rising(),
            vec![&pitched],
            false,
            Start,
            0.9,
            [0.9, 27_764.668_966_737],
            68_235,
        ),
        (
            rising(),
            vec![&whole],
            true,
            Start,
            0.9,
            [0.9, 24_311.688_311_688],
            71_688,
        ),
        (rising(), vec![&whole], true, End, 1.55, [0.25, 0.], 48_623),
        (
            rising(),
            vec![&reversed],
            true,
            Start,
            0.9,
            [0.9, 0.311_688_312],
            71_688,
        ),
        (
            rising(),
            vec![&part],
            false,
            Start,
            0.05,
            [0.05, 13_600.],
            56_400,
        ),
        (
            rising(),
            vec![&part],
            false,
            End,
            9.,
            [0.25, 20_000.],
            76_000,
        ),
        (
            rising(),
            vec![&part],
            true,
            Start,
            0.05,
            [0.05, 12_519.480_519_481],
            57_481,
        ),
        (
            rising(),
            vec![&part, &reversed],
            false,
            Start,
            0.05,
            [0.05, 20_000.],
            56_400,
        ),
        (
            rising(),
            vec![&part, &reversed],
            false,
            End,
            9.,
            [0.25, 0.],
            70_000,
        ),
    ] {
        let extra: Vec<_> = extra.into_iter().cloned().collect();
        let mut rig = Rig::new(&lane, &extra);
        if held {
            rig.hold(77.);
        }
        let before = rig.clip().clone();
        rig.drag(edge, target);
        region(rig.clip(), start, offset, frames);
        if rig.clip() != &before {
            rig.session.undo(rig.session.stamp()).unwrap();
        }
        assert_eq!(rig.clip(), &before);
    }
}

#[test]
fn a_clip_kept_by_a_tempo_mapping_trims_and_then_follows_the_song() {
    use TrimEdge::{End, Start};
    let natural = kept(1. / 6., 13. / 6.);
    for (reversed, edge, target, [start, offset], frames) in [
        (false, Start, 0.9, [0.9, 20_800.], 75_200),
        (false, End, 1.55, [0.25, 0.], 38_216),
        (true, Start, 0.9, [0.9, 0.], 75_200),
        (true, End, 1.55, [0.25, 57_784.], 38_216),
    ] {
        let mut rig = Rig::new(
            &remapped(),
            &[natural.clone(), json!({"reversed":reversed})],
        );
        rig.drag(edge, target);
        region(rig.clip(), start, offset, frames);
        assert!(rig.clip()["retainedTiming"].is_null());
    }
    let mapped = kept(1. / 6., 3.376_031_700_982_149_4);
    for (reversed, edge, target, start, window) in [
        (false, Start, 0.9, 0.9, [0.65, 6.]),
        (false, End, 1.55, 0.25, [0., 1.3]),
        (true, Start, 0.9, 0.9, [0., 5.35]),
        (true, End, 1.55, 0.25, [4.7, 6.]),
    ] {
        let extra = [warped(), mapped.clone(), json!({"reversed":reversed})];
        let mut rig = Rig::new(&remapped(), &extra);
        rig.drag(edge, target);
        let clip = rig.clip();
        near(clip["startBeat"].as_f64().unwrap(), start, 1e-9);
        near(
            clip["warpPlayStart"].as_f64().unwrap_or(0.),
            window[0],
            1e-6,
        );
        near(clip["warpPlayEnd"].as_f64().unwrap(), window[1], 1e-6);
        assert!(clip["retainedTiming"].is_null());
    }
}

#[test]
fn a_kept_warp_ends_where_its_material_does() {
    // 1.5 kept seconds span 3 song beats, but the clip plays 6 beats of its own.
    let timing = json!({"retainedTiming":{"originalStartBeat":0.25, "flatBpm":120.,
        "startSeconds":0.5, "endSeconds":2., "tempoPoints":[]}});
    for (reversed, edge, target, start, window) in [
        (false, TrimEdge::End, 40., 1., [0., 6.]),
        (true, TrimEdge::End, 40., 1., [0., 6.]),
        (false, TrimEdge::Start, 1.5, 1.5, [0.5, 3.]),
        (true, TrimEdge::Start, 1.5, 1.5, [3., 5.5]),
        (true, TrimEdge::Start, 0.2, 1., [3., 6.]),
    ] {
        let extra = [
            warped(),
            timing.clone(),
            json!({"startBeat":1., "reversed":reversed}),
        ];
        let mut rig = Rig::new(&json!([{"beat":0.,"value":120.}]), &extra);
        let song = Song::read(&rig.session, &rig.assets);
        let clip = &song.tracks[0].clips[0];
        near(clip.start, 1., 1e-9);
        near(clip.end, 4., 1e-9);
        rig.drag(edge, target);
        let clip = rig.clip();
        near(clip["startBeat"].as_f64().unwrap(), start, 1e-9);
        near(
            clip["warpPlayStart"].as_f64().unwrap_or(0.),
            window[0],
            1e-9,
        );
        near(clip["warpPlayEnd"].as_f64().unwrap(), window[1], 1e-9);
    }
}

#[test]
fn a_held_tempo_and_a_loop_keep_the_clip_under_the_pointer() {
    use TrimEdge::{End, Start};
    // 77 BPM moves the kept seconds to this beat until an edge edit ends them.
    let shown = 77. / 360.;
    for (edge, target, start, offset, frames) in [
        (Start, 0.9, 0.9, 25_662.337_662_338, 70_338),
        (End, 1. + shown, shown, 0., 37_403),
    ] {
        let mut rig = Rig::new(&remapped(), &[kept(1. / 6., 13. / 6.)]);
        rig.hold(77.);
        rig.drag(edge, target);
        region(rig.clip(), start, offset, frames);
        assert!(rig.clip()["retainedTiming"].is_null());
    }
    for (held, from) in [(false, 0.25), (true, shown)] {
        for (edge, target, start, duration, stays) in [
            (Start, 0.9, 0.9, from + 4.1, false),
            (Start, 0.05, 0.05, from + 4.95, false),
            (End, 1.55, 0.25, 1.55 - from, true),
            (End, 9., 0.25, 9. - from, true),
        ] {
            let looped = json!({"loop":{"begin":0.25,"end":1.75,"offset":0.5,"duration":5.}});
            let mut rig = Rig::new(&remapped(), &[kept(1. / 6., 13. / 6.), looped]);
            if held {
                rig.hold(77.);
            }
            rig.drag(edge, target);
            let clip = rig.clip();
            near(clip["startBeat"].as_f64().unwrap(), start, 1e-9);
            near(clip["loop"]["duration"].as_f64().unwrap(), duration, 1e-9);
            assert_eq!(clip["retainedTiming"].is_object(), stays);
        }
    }
}

#[test]
fn a_take_section_is_trimmed_like_any_other_clip() {
    // The section that the C ABI of Nota ea4778c2 prints for the same edit.
    let section = json!({"takeId":1, "startBeat":1.899_994_754_109_9,
        "sourceOffsetFrames":52_349., "lengthFrames":32_644});
    let mut rig = Rig::new(&rising(), &[section]);
    rig.drag(TrimEdge::Start, 1.3);
    let clip = rig.clip();
    assert_eq!(clip["takeId"], 1);
    near(clip["startBeat"].as_f64().unwrap(), 1.3, 1e-9);
    near(
        clip["sourceOffsetFrames"].as_f64().unwrap(),
        33_557.169_940_248,
        1e-6,
    );
}
