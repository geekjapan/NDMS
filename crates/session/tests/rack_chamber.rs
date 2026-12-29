// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path, sync::Arc};

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{DeviceKind, PreparedSampleTarget, ProjectSession};
use serde_json::json;

fn pulse(at: usize, frame: [f32; 2]) -> Audio {
    let mut frames = vec![[0.0; 2]; 4096];
    frames[at] = frame;
    Audio {
        sample_rate: 48_000,
        frames,
    }
}

fn project(root: &Path, rack: &RackState) -> ProjectSession {
    let root = root.join("source.nota");
    let state = "plugin-states/rack.bin";
    fs::create_dir_all(root.join("plugin-states")).unwrap();
    fs::write(root.join(state), rack.encode().unwrap()).unwrap();
    let track = if rack.kind == RackKind::Audio {
        fs::create_dir(root.join("samples")).unwrap();
        pulse(2048, [0.75, -0.5])
            .write_wav(&root.join("samples/pulse.wav"))
            .unwrap();
        json!({"type":0, "audioClips":[{"sample":"samples/pulse.wav"}],
            "devices":[{"builtinKind":5, "state":state}]})
    } else {
        json!({"type":1, "instrument":{"kind":3, "state":state}})
    };
    fs::write(
        root.join("project.json"),
        json!({"formatVersion":39, "tracks":[track]}).to_string(),
    )
    .unwrap();
    ProjectSession::new(ProjectDocument::open(&root).unwrap())
}

fn chamber() -> Child {
    let mut params: Vec<_> = ndms_effects::builtin_parameters(20)
        .unwrap()
        .iter()
        .map(|p| p.default)
        .collect();
    for (i, value) in [(0, 0.), (3, 0.), (11, 0.), (43, 1.), (45, 1.)] {
        params[i] = value;
    }
    Child {
        kind: 20,
        params,
        ..Child::default()
    }
}

fn render(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(doc, 48_000)
        .unwrap()
        .render(4096, 127)
        .unwrap()
        .frames
}

#[test]
fn rack_chamber_quad_replaces_only_the_addressed_ir_and_replays_after_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut original = RackState::empty(RackKind::Audio);
    original.chains.push(Chain {
        mute: true,
        effects: vec![chamber()],
        ..Chain::default()
    });
    original.chains.push(Chain {
        effects: vec![
            Child {
                kind: 2,
                bypassed: true,
                ..Child::default()
            },
            chamber(),
        ],
        ..Chain::default()
    });
    let mut song = project(root, &original);
    let track = song.track_id(0).unwrap();
    let rack = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    let target = |slot| PreparedSampleTarget::RackChamber {
        rack,
        outer_chain: None,
        chain: 1,
        slot,
    };
    let mut left = pulse(128, [0.5, 0.0]);
    left.frames[512][1] = -0.5;
    let mut right = pulse(1024, [0.75, 0.0]);
    right.frames[1536][1] = -1.0;
    let ir = PreparedAudio::stage_chamber_ir(Arc::new(left), 4, Some(Arc::new(right))).unwrap();
    let before = song.stamp();
    for slot in [0, 2] {
        assert!(
            song.assign_prepared_sample(before, target(slot), ir.clone(), 60, "Sample 2")
                .is_err()
        );
        assert_eq!(song.stamp(), before);
    }
    let (after, assigned) = song
        .assign_prepared_sample(before, target(1), ir, 60, "Sample 2")
        .unwrap();
    assert_eq!(assigned, track);
    let loaded = song.rack_state(rack).unwrap();
    let mut expected = original.clone();
    let child = &mut expected.chains[1].effects[1];
    child.params[6] = 1.;
    child.payload = loaded.chains[1].effects[1].payload.clone();
    assert_eq!(loaded, expected);
    let pcm = render(song.document());
    for (delay, channel, sign) in [(128, 0, 1.), (512, 1, -1.), (1024, 0, -1.), (1536, 1, 1.)] {
        // Chamber keeps eight frames before the first non-silent tap.
        let sample = pcm[2048 + delay - (128 - 8)];
        assert!(
            sample[channel] * sign > 0.001 && sample[1 - channel].abs() < 1e-5,
            "{delay}: {sample:?}"
        );
    }
    let saved = tmp.path().join("saved.nota");
    ndms_storage::save_as(song.document(), &saved).unwrap();
    let undone = song.undo(after).unwrap();
    assert_eq!(song.rack_state(rack).unwrap(), original);
    assert!(!song.can_undo());
    song.redo(undone).unwrap();
    assert_eq!(render(song.document()), pcm);
    let restored = ProjectSession::new(ProjectDocument::open(&saved).unwrap());
    assert_eq!(render(restored.document()), pcm);
    let id = restored
        .device_id(restored.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let state = restored.rack_state(id).unwrap();
    let bytes = state.chains[1].effects[1].payload.bytes().unwrap();
    let preview = ndms_effects::ChamberIrPreview::from_state(bytes)
        .unwrap()
        .unwrap();
    assert_eq!(preview.name, "Sample 2");
    assert_eq!(preview.channels, 4);
    assert_eq!(preview.sample_rate, 48000.);
    assert_eq!(preview.seconds, 3976. / 48000.);
    let peaks: Vec<_> = preview
        .peaks
        .into_iter()
        .filter(|peak| *peak > 0.)
        .collect();
    // Chamber.cpp 516-534 and ChamberViews.cs 168-175 at ea4778c2 draw the first and fourth
    // channels, each against its own peak.
    assert_eq!(peaks, [1., 1.]);
    assert!(ndms_effects::ChamberIrPreview::from_state(&bytes[..bytes.len() - 1]).is_err());
}

#[test]
fn rack_chamber_keeps_the_decoded_cut_of_a_source_with_other_channels() {
    // The first sound of the kept pair is far behind the eight-frame lead, because a channel
    // that is not stored sounded first.
    let mut original = RackState::empty(RackKind::Audio);
    original.chains.push(Chain {
        effects: vec![chamber()],
        ..Chain::default()
    });
    for (channels, kept) in [(3, 2), (5, 4), (8, 4)] {
        let tmp = tempfile::tempdir().unwrap();
        let mut song = project(tmp.path(), &original);
        let track = song.track_id(0).unwrap();
        let rack = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        let first = Arc::new(pulse(128, [0.5, 0.25]));
        let second = (kept == 4).then(|| Arc::new(pulse(256, [-0.25, 1.0])));
        let missing = second.is_none().then(|| first.clone());
        assert!(PreparedAudio::stage_chamber_ir(first.clone(), channels, missing).is_err());
        let ir = PreparedAudio::stage_chamber_ir(first, channels, second).unwrap();
        assert_eq!(ir.source_channels(), channels);
        ir.verify().unwrap();
        let stamp = song.stamp();
        let sampler = PreparedSampleTarget::NewTrack {
            kind: ndms_session::SampleInstrumentKind::Sampler,
            name: "Sampler".into(),
        };
        assert!(
            song.assign_prepared_sample(stamp, sampler, ir.clone(), 60, "Sample 3")
                .is_err()
        );
        let target = PreparedSampleTarget::RackChamber {
            rack,
            outer_chain: None,
            chain: 0,
            slot: 0,
        };
        let (after, _) = song
            .assign_prepared_sample(stamp, target, ir, 60, "Sample 3")
            .unwrap();
        let check = |song: &ProjectSession| {
            let id = song.track_id(0).unwrap();
            let id = song.device_id(id, DeviceKind::Audio, 0).unwrap();
            let state = song.rack_state(id).unwrap();
            let bytes = state.chains[0].effects[0].payload.bytes().unwrap();
            let ir = ndms_effects::ChamberIrPreview::from_state(bytes);
            let ir = ir.unwrap().unwrap();
            assert_eq!((ir.channels, ir.seconds), (kept, 4096. / 48000.));
            assert!(ir.peaks[128 * 320 / 4096] >= 0.5);
            render(song.document())
        };
        let pcm = check(&song);
        assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.001));
        let saved = tmp.path().join("saved.nota");
        ndms_storage::save_as(song.document(), &saved).unwrap();
        let undone = song.undo(after).unwrap();
        assert_eq!(song.rack_state(rack).unwrap(), original);
        song.redo(undone).unwrap();
        assert_eq!(check(&song), pcm);
        let reopened = ProjectSession::new(ProjectDocument::open(&saved).unwrap());
        assert_eq!(check(&reopened), pcm);
    }
}

#[test]
fn rack_chamber_nested_drum_keeps_bypass_and_short_parameter_list_defaults() {
    let tmp = tempfile::tempdir().unwrap();
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 36,
        effects: vec![Child {
            kind: 20,
            bypassed: true,
            params: vec![0.125],
            ..Child::default()
        }],
        ..Chain::default()
    });
    let mut original = RackState::empty(RackKind::Instrument);
    original.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let mut song = project(tmp.path(), &original);
    let rack = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let ir = PreparedAudio::stage(Arc::new(pulse(0, [0.5; 2])), 1).unwrap();
    let target = PreparedSampleTarget::RackChamber {
        rack,
        outer_chain: Some(0),
        chain: 0,
        slot: 0,
    };
    song.assign_prepared_sample(song.stamp(), target, ir, 60, "Sample 1")
        .unwrap();
    let loaded = song.rack_state(rack).unwrap();
    let fx = &loaded.chains[0].instrument.payload.rack().unwrap().chains[0].effects[0];
    assert!(fx.bypassed);
    assert_eq!(fx.params[0], 0.125);
    assert_eq!(fx.params[1], 0.35);
    assert_eq!(fx.params[6], 1.0);
    assert!(fx.payload.bytes().unwrap().starts_with(b"CHMB"));
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.rack_state(rack).unwrap(), original);
}
