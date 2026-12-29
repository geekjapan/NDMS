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
    assert_eq!(peaks, [0.5, 0.5, 0.75, 1.]);
    assert!(ndms_effects::ChamberIrPreview::from_state(&bytes[..bytes.len() - 1]).is_err());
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

#[test]
fn rack_chamber_uses_extra_peaks_only_for_the_ir_and_preserves_them_through_staging() {
    for quad in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let mut initial = RackState::empty(RackKind::Audio);
        initial.chains.push(Chain {
            effects: vec![chamber()],
            ..Chain::default()
        });
        let mut song = project(tmp.path(), &initial);
        let track = song.track_id(0).unwrap();
        let rack = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        let ir = PreparedAudio::stage_chamber_ir(
            Arc::new(pulse(128, [0.5, -0.25])),
            if quad { 4 } else { 2 },
            quad.then(|| Arc::new(pulse(1024, [0.75, -1.]))),
        )
        .unwrap();
        assert!(ir.clone().with_chamber_peaks(vec![1.; 4095]).is_err());
        assert!(ir.clone().with_chamber_peaks(vec![f32::NAN; 4096]).is_err());
        let mut peaks = vec![0.; 4096];
        peaks[64] = 1.;
        let ir = ir.with_chamber_peaks(peaks).unwrap();
        assert!(ir.streamed().is_err());
        assert!(
            song.document()
                .with_prepared_audio_asset(ir.clone())
                .is_err()
        );
        let stamp = song.stamp();
        let other = PreparedSampleTarget::NewTrack {
            kind: ndms_session::SampleInstrumentKind::Sampler,
            name: "Other".into(),
        };
        assert!(matches!(
            song.assign_prepared_sample(stamp, other, ir.clone(), 60, "Sample 1"),
            Err(ndms_session::SessionError::InvalidEdit(
                "multichannel audio requires a Chamber device"
            ))
        ));
        assert_eq!(song.stamp(), stamp);
        let destination = PreparedSampleTarget::RackChamber {
            rack,
            outer_chain: None,
            chain: 0,
            slot: 0,
        };
        let (after, _) = song
            .assign_prepared_sample(stamp, destination, ir, 60, "Sample 1")
            .unwrap();
        let loaded = song.rack_state(rack).unwrap();
        let state = loaded.chains[0].effects[0].payload.bytes().unwrap();
        let preview = ndms_effects::ChamberIrPreview::from_state(state)
            .unwrap()
            .unwrap();
        assert_eq!(preview.channels, if quad { 4 } else { 2 });
        assert_eq!(preview.seconds, 4040. / 48000.);
        let pcm = render(song.document());
        // Chamber.cpp:569–598. The channel that triggered the trim is never convolved.
        assert!(pcm[2048 + 8].iter().all(|s| s.abs() < 1e-5));
        assert!(pcm[2048 + 72][0] > 0.001);
        let saved = tmp.path().join("project.nota");
        ndms_storage::save_as(song.document(), &saved).unwrap();
        let undone = song.undo(after).unwrap();
        assert_eq!(song.rack_state(rack).unwrap(), initial);
        song.redo(undone).unwrap();
        assert_eq!(render(song.document()), pcm);
        assert_eq!(render(&ProjectDocument::open(&saved).unwrap()), pcm);
    }
}
