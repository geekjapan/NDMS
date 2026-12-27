// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use eframe::egui::{Event, accesskit};
use ndms_project::ProjectDocument;
use ndms_session::TrackKind;

#[test]
fn stock_processor_cards_edit_a_parameter_and_undo_through_egui() {
    // Stock card counts from P13, P17 and P18. P19's four racks have their own interaction test.
    for (stage, count) in [
        (DeviceKind::Audio, 29),
        (DeviceKind::Midi, 6),
        (DeviceKind::Instrument, 17),
    ] {
        let stock: Vec<_> = available_devices(stage)
            .into_iter()
            .filter(|(_, slug)| !slug.starts_with("custom-") && !slug.ends_with("-rack"))
            .collect();
        assert_eq!(stock.len(), count, "{stage:?}");
        for (kind, slug) in stock {
            check_card(stage, kind, &device_name(slug));
        }
    }
}

fn check_card(stage: DeviceKind, kind: i32, title: &str) {
    let ctx = tests::test_context();
    ctx.enable_accesskit();
    let mut editor = DeviceEditor::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: if stage == DeviceKind::Audio {
                    TrackKind::Audio
                } else {
                    TrackKind::Instrument
                },
                name: "Card test".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let mut setup = Vec::new();
    if stage == DeviceKind::Instrument {
        setup.push(Command::RemoveDevice {
            device: session.device_id(track, stage, 0).unwrap(),
        });
    }
    setup.push(Command::InsertDevice {
        track,
        kind: stage,
        builtin_kind: kind,
        index: 0,
    });
    session
        .apply(session.stamp(), &setup)
        .unwrap_or_else(|error| panic!("{title}: {error}"));
    let device = session.device_id(track, stage, 0).unwrap();

    let mut frame = |session: &ProjectSession, event| {
        let (output, commands) =
            tests::frame_with_events_at_height(&ctx, &mut editor, session, track, event, 1000.0);
        (output.platform_output.accesskit_update.unwrap(), commands)
    };
    let (closed, edits) = frame(&session, vec![]);
    assert!(edits.is_empty(), "{title}");
    let (header, _) = closed
        .nodes
        .iter()
        .find(|(_, node)| node.label().or(node.value()) == Some(title))
        .unwrap_or_else(|| panic!("missing card {title}"));
    let (_, edits) = frame(
        &session,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target: *header,
            data: None,
        })],
    );
    assert!(edits.is_empty(), "{title}");

    let (open, edits) = frame(&session, vec![]);
    assert!(edits.is_empty(), "{title}");
    let (control, original, min, max) = open
        .nodes
        .iter()
        .find_map(|(id, node)| {
            let min = node.min_numeric_value()?;
            let max = node.max_numeric_value()?;
            let value = node.numeric_value()?;
            (min < max && node.supports_action(accesskit::Action::SetValue))
                .then_some((*id, value, min, max))
        })
        .unwrap_or_else(|| panic!("{title} has no editable parameter"));
    let wanted = if original <= (min + max) * 0.5 {
        max
    } else {
        min
    };
    let (_, edits) = frame(
        &session,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::SetValue,
            target: control,
            data: Some(accesskit::ActionData::NumericValue(wanted)),
        })],
    );
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { device: id, value, .. }]
            if *id == device && *value == wanted),
        "{title}: {edits:?}"
    );
    let before = session.document().manifest().clone();
    session
        .apply(session.stamp(), &edits)
        .unwrap_or_else(|error| panic!("{title}: {error}"));
    assert_ne!(*session.document().manifest(), before, "{title}");
    let read = |tree: accesskit::TreeUpdate| {
        tree.nodes
            .iter()
            .find(|(id, _)| *id == control)
            .and_then(|(_, node)| node.numeric_value())
            .unwrap_or_else(|| panic!("{title}: edited control disappeared"))
    };
    let (edited, edits) = frame(&session, vec![]);
    assert!(edits.is_empty(), "{title}");
    assert_eq!(read(edited), wanted, "{title}");

    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), before, "{title}");
    let (restored, edits) = frame(&session, vec![]);
    assert!(edits.is_empty(), "{title}");
    assert_eq!(read(restored), original, "{title}");
}
