// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::custom_devices::{Action, Approvals, Device, Review};
use crate::settings::MpeBendRange;
use ndms_session::{Command, DeviceKind};

#[test]
fn f2392_custom_instrument_plays_member_expression_and_releases_through_the_input_port() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":1, "armed":true, "volume":1.0, "pan":0.0}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let stage = DeviceKind::Instrument;
    session
        .apply(
            session.stamp(),
            &[Command::InsertCustomDevice {
                track: Some(track),
                kind: stage,
                index: 0,
                source: "export default device({kind:'instrument', voices:2, voice:{
            process(){return [note.gate*note.hz/3520, note.gate*(note.pressure+2*note.slide)/8];}
        }});"
                    .into(),
                samples: vec![],
            }],
        )
        .unwrap();
    let device = Device {
        track,
        stage,
        id: session.device_id(track, stage, 0).unwrap(),
    };
    let graph = stamp(&session);
    let mut approvals = Approvals::default();
    let review = Review::read(&session, device).unwrap();
    approvals
        .apply(
            &session,
            Action::Approve {
                stamp: session.stamp(),
                review,
            },
        )
        .unwrap();
    let plan = approvals.live_plan(&session).unwrap();
    let document = plan.prepare_document(session.document()).unwrap();
    let renderer = Renderer::prepare_with_custom(&document, 48_000, plan.programs()).unwrap();
    let (mut control, mut audio) = connect(renderer, graph);
    let settings = MpeInputPreferences {
        enabled: true,
        bend_range: MpeBendRange::Semitones12,
    };
    let mut port = Port::new(
        -35,
        bindings(&session, &[], [-35].into_iter(), settings)
            .remove(&-35)
            .unwrap(),
    );
    let mut held = HeldKeys::default();
    let mut check = |messages: &[(u8, u8, u8)], pressed: u128, expected: [f32; 2]| {
        for &(command, first, second) in messages {
            port.packet(&mut held.on(&mut control), packet(command, first, second))
                .unwrap();
        }
        let mut frames = [[0.0; 2]; 128];
        audio.process(&mut frames);
        assert_eq!(control.pressed_pitches(graph, 0), pressed);
        assert!(!control.snapshot().playing);
        assert_eq!(control.snapshot().position, 0);
        let expected = expected.map(|v| v * std::f32::consts::FRAC_1_SQRT_2);
        for actual in frames {
            assert!(
                (actual[0] - expected[0]).abs() < 1e-6 && (actual[1] - expected[1]).abs() < 1e-6,
                "got {actual:?}, expected {expected:?} after {messages:?}"
            );
        }
    };
    let both = (1 << 69) | (1 << 57);
    check(
        &[
            (0xe1, 127, 127),
            (0xd1, 127, 0),
            (0xb1, 74, 0),
            (0xb2, 74, 127),
            (0x91, 69, 127),
            (0x92, 57, 127),
        ],
        both,
        [0.3125, 0.375],
    );
    check(&[(0xe1, 0, 64), (0xd1, 0, 0)], both, [0.1875, 0.25]);
    check(&[(0x82, 57, 0), (0xb1, 74, 127)], 1 << 69, [0.125, 0.25]);
    check(&[(0x91, 69, 0)], 0, [0.0, 0.0]);
}
