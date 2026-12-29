// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;

use super::*;

fn media(document: &ProjectDocument) -> Media<'_> {
    Media::new(
        document,
        TempoMap::from_manifest(document.manifest()).unwrap(),
    )
}

#[test]
fn midi_overwrite_keeps_onsets_lengths_expression_and_controller_boundaries() {
    let document = ProjectDocument::new();
    let clip = json!({
        "startBeat": 2, "lengthBeats": 8, "active": false, "clipSourceId": 15,
        "notes": [
            {"pitch":60,"start":1,"length":4,"mpe":{"pressure":[0,0.25]}},
            {"pitch":61,"start":2,"length":2},
            {"pitch":62,"start":4,"length":3},
            {"pitch":63,"start":8.25,"length":0.5}
        ],
        "controllers": [
            {"ctl":1,"beats":[0,8],"values":[0,1]},
            {"ctl":64,"beats":[0,2,4,7],"values":[0,1,0,1]}
        ]
    });
    let overwrite = |from, to| {
        media(&document)
            .overwrite_remainders(&clip, ClipKind::Midi, from, to)
            .unwrap()
    };
    assert_eq!(overwrite(0., 2.), None);
    assert_eq!(overwrite(10., 11.), None);
    assert_eq!(overwrite(2., 10.), Some(vec![]));
    assert_eq!(overwrite(0., 6.).unwrap().len(), 1);
    let [left, right]: [Value; 2] = overwrite(4., 6.).unwrap().try_into().unwrap();
    assert_eq!(left["startBeat"], 2.);
    assert_eq!(left["lengthBeats"], 2.);
    assert_eq!(left["notes"].as_array().unwrap().len(), 1);
    assert_eq!(left["notes"][0]["length"], 4);
    assert_eq!(left["notes"][0]["mpe"], clip["notes"][0]["mpe"]);
    assert_eq!(left["controllers"][0]["values"], json!([0., 0.25]));
    assert_eq!(left["controllers"][1]["values"], json!([0.]));
    assert_eq!(right["startBeat"], 6.);
    assert_eq!(right["lengthBeats"], 4.);
    assert_eq!(right["notes"].as_array().unwrap().len(), 2);
    assert_eq!(right["notes"][0]["pitch"], 62);
    assert_eq!(right["notes"][0]["start"], 0.);
    assert_eq!(right["notes"][0]["length"], 3);
    assert_eq!(right["notes"][1]["start"], 4.25);
    assert_eq!(right["controllers"][0]["values"], json!([0.5, 1.]));
    assert_eq!(right["controllers"][1]["beats"], json!([0., 3.]));
    for piece in [left, right] {
        assert_eq!(piece["active"], false);
        assert!(piece.get("clipSourceId").is_none());
    }
}

fn audio_document() -> (tempfile::TempDir, ProjectDocument, String) {
    let temp = tempfile::tempdir().unwrap();
    let sample = temp.path().join("overwrite.wav");
    Audio {
        sample_rate: 8_000,
        frames: vec![[0.; 2]; 50_000],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let sample = sample.canonicalize().unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(temp.path(), &sample)
        .unwrap();
    (temp, document, sample.to_str().unwrap().to_owned())
}

#[test]
fn overwrite_plays_a_saved_region_to_the_end_of_the_file() {
    let (_temp, document, sample) = audio_document();
    let mut clip = json!({"sample":sample,"sourceOffsetFrames":38000.5,"lengthFrames":12000});
    let pieces = media(&document)
        .overwrite_remainders(&clip, ClipKind::Audio, 1., 2.)
        .unwrap()
        .unwrap();
    assert_eq!(pieces.len(), 2);
    assert_eq!(pieces[1]["sourceOffsetFrames"], 46000.5);
    assert_eq!(pieces[1]["lengthFrames"], 4000);
    // A longer saved length plays what the file has (effectiveLength, Track.cpp:73).
    clip["lengthFrames"] = json!(12001);
    let longer = media(&document)
        .overwrite_remainders(&clip, ClipKind::Audio, 1., 2.)
        .unwrap()
        .unwrap();
    assert_eq!(longer[1]["sourceOffsetFrames"], 46000.5);
    assert_eq!(longer[1]["lengthFrames"], 4000);
    // A start past the file plays nothing, so it stays refused.
    clip["sourceOffsetFrames"] = json!(50001);
    assert!(
        media(&document)
            .overwrite_remainders(&clip, ClipKind::Audio, 1., 2.)
            .is_err()
    );
}

#[test]
fn recorded_pass_rejects_playback_past_the_launch_and_an_unrelated_track() {
    let (_temp, document, sample) = audio_document();
    let slot = json!({"sample":sample,"lengthFrames":8000,"startBeat":0.});
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"sessionSlots":[{"scene":0,"audio":slot}], "audioClips":[
        {"sample":sample,"lengthFrames":4000,"startBeat":4.}
    ]}]);
    let document = document.with_manifest(manifest).unwrap();
    let mut pass = crate::RecordedPass::new(None);
    assert!(
        pass.overwrite(&mut media(&document), 0, 0, 0.0..1.0, vec![slot.clone()])
            .is_err()
    );
    pass.overwrite(&mut media(&document), 0, 0, 0.0..2.0, vec![slot])
        .unwrap();
    let mut session = crate::ProjectSession::new(ProjectDocument::new());
    assert!(
        session
            .adopt_recorded_pass(session.stamp(), document, &pass)
            .is_err()
    );
}

#[test]
fn overwrite_preserves_unrendered_loop_payloads_and_their_phase() {
    let (_temp, document, sample) = audio_document();
    let clip = json!({
        "startBeat":2,"lengthBeats":8,"clipSourceId":15,"active":false,
        "loop":{"begin":0,"end":2,"offset":0.75},
        "notes":[{"pitch":60,"start":0.25,"length":0.5}],
        "controllers":[{"ctl":1,"beats":[0,1],"values":[0,1]}],
        "volumeEnvelope":[{"beat":0,"value":0},{"beat":8,"value":1}]
    });
    let right = &media(&document)
        .overwrite_remainders(&clip, ClipKind::Midi, 4., 6.)
        .unwrap()
        .unwrap()[1];
    assert_eq!(right["loop"]["offset"], 4.75);
    assert_eq!(right["clipSourceId"], 15);
    assert_eq!(right["notes"], clip["notes"]);
    assert_eq!(right["controllers"], clip["controllers"]);
    assert_eq!(right["volumeEnvelope"][0]["value"], 0.5);

    let clip = json!({
        "sample":sample,"startBeat":2,"lengthFrames":8000,"clipSourceId":16,"active":false,
        "loop":{"begin":0,"end":2,"offset":0.75,"duration":8},
        "loopTiming":{"offset":0.25,"duration":10,"fades":2},
        "volumeEnvelope":[{"beat":0,"value":0},{"beat":8,"value":1}]
    });
    let [left, right]: [Value; 2] = media(&document)
        .overwrite_remainders(&clip, ClipKind::Audio, 4., 6.)
        .unwrap()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(left["loop"]["duration"], 2.);
    assert_eq!(right["loop"]["duration"], 4.);
    assert_eq!(right["loop"]["offset"], 4.75);
    assert_eq!(right["loopTiming"]["offset"], 4.25);
    for piece in [left, right] {
        assert_eq!(piece["volumeEnvelope"], clip["volumeEnvelope"]);
        assert_eq!(piece["loopTiming"]["duration"], 10);
        assert_eq!(piece["loopTiming"]["fades"], 2);
        assert_eq!(piece["clipSourceId"], 16);
        assert_eq!(piece["active"], false);
    }
}

#[test]
fn reversed_audio_overwrite_truncates_pitched_source_frames_using_elapsed_tempo() {
    let (_temp, document, sample) = audio_document();
    let mut manifest = document.manifest().clone();
    manifest["master"]["automation"] = json!([{"target":6,"points":[
        {"beat":0,"value":120},{"beat":2,"value":120},{"beat":2,"value":60}
    ]}]);
    let document = document.with_manifest(manifest).unwrap();
    let clip = json!({
        "sample":sample,"startBeat":1,"sourceOffsetFrames":300,"lengthFrames":48000,
        "reversed":true,"pitchSemitones":12,"clipSourceId":15,"active":false,"joinedEdges":3,
        "adsr":{"attack":0.1,"decay":0.2,"release":0.3},
        "volumeEnvelope":[{"beat":0,"value":0},{"beat":4,"value":1}],
        "panEnvelope":[{"beat":0,"value":0.5},{"beat":4,"value":-0.5}]
    });
    let [left, right]: [Value; 2] = media(&document)
        .overwrite_remainders(&clip, ClipKind::Audio, 1.25003, 3.25003)
        .unwrap()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(left["sourceOffsetFrames"], 46_300.);
    assert_eq!(left["lengthFrames"], 2_000);
    assert_eq!(right["sourceOffsetFrames"], 300.);
    assert_eq!(right["lengthFrames"], 20_000);
    assert_eq!(right["startBeat"], 3.25003);
    assert_eq!(left["adsr"]["attack"], 0.1);
    assert_eq!(left["adsr"]["release"], 0.);
    assert_eq!(left["joinedEdges"], 1);
    assert_eq!(right["adsr"]["attack"], 0.);
    assert_eq!(right["adsr"]["decay"], 0.);
    assert_eq!(right["adsr"]["release"], 0.3);
    assert_eq!(right["joinedEdges"], 2);
    let volume = right["volumeEnvelope"][0]["value"].as_f64().unwrap();
    assert!((volume - 0.5625075).abs() < 1e-9);
    let pan = right["panEnvelope"][0]["value"].as_f64().unwrap();
    assert!((pan + 0.0625075).abs() < 1e-9);
    for piece in [left, right] {
        assert_eq!(piece["clipSourceId"], 15);
        assert_eq!(piece["active"], false);
        assert_eq!(piece["reversed"], true);
    }
    let sliver = media(&document)
        .overwrite_remainders(&clip, ClipKind::Audio, 1.00001, 5.)
        .unwrap()
        .unwrap();
    assert!(sliver.is_empty());
}

#[test]
fn reversed_warp_overwrite_preserves_retained_source_clock_and_window() {
    let (_temp, document, sample) = audio_document();
    let clip = json!({
        "sample":sample,"startBeat":1,"warpEnabled":1,"reversed":true,"clipSourceId":15,
        "warpMarkers":[{"src":0,"beat":0},{"src":50000,"beat":8}],
        "warpPlayStart":2,"warpPlayEnd":6,
        "volumeEnvelope":[{"beat":0,"value":0},{"beat":4,"value":1}],
        "retainedTiming":{"originalStartBeat":1,"flatBpm":120,"startSeconds":0.5,"endSeconds":4.5,
            "tempoPoints":[{"beat":0,"value":120},{"beat":1,"value":120},{"beat":1,"value":60}]}
    });
    let [left, right]: [Value; 2] = media(&document)
        .overwrite_remainders(&clip, ClipKind::Audio, 3., 7.)
        .unwrap()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(left["warpPlayStart"], 5.);
    assert_eq!(left["warpPlayEnd"], 6.);
    assert_eq!(left["retainedTiming"]["startSeconds"], 0.5);
    assert_eq!(left["retainedTiming"]["endSeconds"], 1.5);
    assert_eq!(right["warpPlayStart"], 2.);
    assert_eq!(right["warpPlayEnd"], 3.);
    assert_eq!(right["retainedTiming"]["startSeconds"], 3.5);
    assert_eq!(right["retainedTiming"]["endSeconds"], 4.5);
    assert_eq!(right["retainedTiming"]["originalStartBeat"], 4.);
    assert_eq!(right["volumeEnvelope"][0]["value"], 0.75);
    for piece in [left, right] {
        assert_eq!(piece["clipSourceId"], 15);
        assert_eq!(
            piece["retainedTiming"]["warpSource"],
            json!({"startSeconds":0.5,"originalStartBeat":1.0,"playStart":2.0,"playEnd":6.0})
        );
    }
}

#[test]
fn f0876_overwrite_keeps_the_end_of_the_clip_to_the_last_bit() {
    let document = ProjectDocument::new();
    let mut media = Media::new(&document, TempoMap::constant(120.).unwrap());
    let beat = |frame: u32| f64::from(frame) / 24_000.;
    let mut looped = false;
    // A slot launched before a one-beat loop, whose second lap covers part of the first.
    for start in (512..24_000).step_by(512).map(beat) {
        for cut in (24_576..47_616).step_by(512).map(beat) {
            looped = !looped;
            let clip = json!({"startBeat":start, "lengthBeats":2. - start, "active":true,
                "notes":[], "loop": looped.then(|| json!({"begin":0, "end":0.5, "duration":2. - start}))});
            let pieces = media
                .overwrite_remainders(&clip, ClipKind::Midi, 1., cut)
                .unwrap()
                .unwrap();
            let span = |piece: &Value| {
                let [start, length] =
                    ["startBeat", "lengthBeats"].map(|k| piece[k].as_f64().unwrap());
                (start, start + length)
            };
            assert_eq!(
                pieces.iter().map(span).collect::<Vec<_>>(),
                [(start, 1.), (cut, 2.)]
            );
        }
    }
}
