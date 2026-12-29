// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::ControllerAction;
use serde_json::json;

use super::*;
use crate::midi_monitor::Monitor;

#[test]
fn f2272_reconnecting_restores_each_profile_without_restoring_sharing_or_opening_outputs() {
    let session = ProjectSession::new(ndms_project::ProjectDocument::new());
    let mut monitor = Monitor::default();
    let mut storage = Storage::default();
    let connect = |monitor: &mut Monitor, id, name: &str| {
        let port = MidiPortInfo {
            id,
            name: name.into(),
        };
        monitor.controller.preferences.source = Some(Port::from(&port));
        monitor.controller.disconnect();
        monitor.controller.queue_timed_for_test(&session, [], true);
        monitor.refresh_controller_profile(&[port]);
        monitor.mcp_input(&session).unwrap()
    };
    let list = |monitor: &mut Monitor, uid| {
        monitor
            .mcp(&ControllerAction::Controllers, &session, uid)
            .unwrap()
    };
    let choose = |monitor: &mut Monitor, uid: &str, profile: &str, enabled, pickup| {
        monitor
            .mcp_controller(
                &ControllerAction::SetController {
                    uid: uid.into(),
                    profile: Some(profile.into()),
                    enabled: Some(enabled),
                    pickup: Some(pickup),
                },
                &session,
                Some(uid),
                true,
            )
            .unwrap()
    };

    let first = connect(&mut monitor, 10, "Twin");
    let hui = choose(&mut monitor, &first, "hui", false, true);
    assert_eq!(hui["stage"], "Matched");
    assert!(!monitor.controller.input_for_test().surface_claimed());
    let second = connect(&mut monitor, 20, "Twin");
    assert_ne!(first, second);
    assert_eq!(list(&mut monitor, Some(&first)), json!([]));
    assert_eq!(list(&mut monitor, Some(&second))[0]["stage"], "Unmatched");
    let mcu = choose(&mut monitor, &second, "mcu", true, false);
    assert_eq!(mcu["stage"], "Active");
    assert!(monitor.controller.input_for_test().surface_claimed());
    assert!(!monitor.controller.surface_feedback_enabled());
    assert!(monitor.save_pending_profile(&mut storage));
    assert!(!monitor.save_pending_profile(&mut storage));

    let mut restored = Monitor::load(Some(&storage), None);
    assert_eq!(list(&mut restored, Some(&second)), json!([]));
    assert_eq!(connect(&mut restored, 20, "Twin"), second);
    assert_eq!(list(&mut restored, None), json!([]));
    assert_eq!(list(&mut restored, Some(&second))[0], mcu);
    let renamed = connect(&mut restored, 10, "Replacement");
    assert_eq!(list(&mut restored, Some(&renamed))[0]["stage"], "Unmatched");
    assert_eq!(connect(&mut restored, 10, "Twin"), first);
    assert_eq!(list(&mut restored, Some(&first))[0], hui);
    restored
        .mcp(
            &ControllerAction::SetDevice {
                uid: first.clone(),
                enabled: true,
            },
            &session,
            Some(&first),
        )
        .unwrap();
    assert!(restored.controller.input_for_test().surface_claimed());
    assert!(restored.save_pending_profile(&mut storage));
    let mut reopened = Monitor::load(Some(&storage), None);
    connect(&mut reopened, 10, "Twin");
    let row = &list(&mut reopened, Some(&first))[0];
    assert_eq!(row["stage"], "Active");
    assert_eq!(row["protocol"], "hui");
    assert_eq!(row["pickup"], true);
    assert!(!session.can_undo());
}

#[test]
fn f2272_ambiguous_missing_or_renamed_input_is_unavailable_to_mcp_and_scripts() {
    let session = ProjectSession::new(ndms_project::ProjectDocument::new());
    let mut monitor = Monitor::default();
    let port = MidiPortInfo {
        id: 11,
        name: "Twin".into(),
    };
    let other = MidiPortInfo {
        id: 12,
        name: port.name.clone(),
    };
    let renamed = MidiPortInfo {
        id: port.id,
        name: "Different".into(),
    };
    monitor.controller.preferences.source = Some(Port::from(&port));
    monitor.controller.queue_timed_for_test(&session, [], true);
    monitor.refresh_controller_profile(std::slice::from_ref(&port));
    let uid = monitor.mcp_input(&session).unwrap();
    let approved = monitor.controller_input_scope(&session).unwrap();
    monitor
        .mcp(&ControllerAction::ArmLearn(true), &session, Some(&uid))
        .unwrap();
    assert!(monitor.controller.learn_armed.is_some());
    for inventory in [vec![port.clone(), other], vec![], vec![renamed]] {
        monitor.refresh_controller_profile(&inventory);
        assert!(monitor.controller.learn_armed.is_none());
        assert!(monitor.script_controller_snapshot(&session).is_none());
        assert_eq!(
            monitor
                .mcp(&ControllerAction::Controllers, &session, Some(&uid))
                .unwrap(),
            json!([])
        );
        assert!(
            monitor
                .mcp(
                    &ControllerAction::SetDevice {
                        uid: uid.clone(),
                        enabled: false
                    },
                    &session,
                    Some(&uid)
                )
                .is_err()
        );
    }
    monitor.refresh_controller_profile(&[port]);
    assert!(monitor.controller_input_scope(&session).unwrap() != approved);
    let row = &monitor
        .mcp(&ControllerAction::Controllers, &session, Some(&uid))
        .unwrap()[0];
    assert_eq!(row["enabled"], true);
    assert!(!monitor.save_pending_profile(&mut Storage::default()));
}
