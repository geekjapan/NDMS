// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_racks::{Chain, Child, RackKind, RackState};

#[test]
fn f1264_detached_keys_revoices_a_track_or_a_rack_chain_in_one_undo() {
    for rack in [false, true] {
        let mut doc = project();
        let mut instrument = json!({"kind":16});
        if rack {
            let mut state = RackState::empty(RackKind::Instrument);
            state.chains.push(Chain {
                name: "Electric piano".into(),
                instrument: Child {
                    kind: 16,
                    ..Child::default()
                },
                ..Chain::default()
            });
            let (next, reference) = doc.with_plugin_state(&state.encode().unwrap()).unwrap();
            doc = next;
            instrument = json!({"kind":3, "state":reference});
        }
        let mut manifest = doc.manifest().clone();
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "type":1, "name":"Piano", "instrument":instrument,
        }));
        let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
        test.app.settings.current.language = Language::English;
        let track = test.session().track_id(2).unwrap();
        let device = test
            .session()
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        test.dispatch(vec![Action::SelectTrack(track)]);
        if rack {
            test.open_control("Instrument Rack");
            test.open_control("Electric piano");
            test.open_control("Keys: Dedicated device editor");
        } else {
            test.open_control("Keys: Open this device in a separate window");
        }
        test.until_visible("Dock device editor");
        let read = |session: &ProjectSession| {
            if rack {
                let state = session.rack_state(device).unwrap();
                ndms_instruments::parameter_values(16, state.chains[0].instrument.payload.bytes())
                    .unwrap()
            } else {
                let doc = session.document();
                ndms_instruments::read_parameter_values(
                    doc,
                    &doc.manifest()["tracks"][2]["instrument"],
                )
                .unwrap()
            }
        };
        let before = read(test.session());
        let mut expected = before.clone();
        expected[0] = 2. / 3.;
        expected[8] = 0.5;
        expected[9] = 0.28;
        expected[32] = 2. / 3.;
        test.open_control("Reed");
        assert_eq!(read(test.session()), expected);
        test.dispatch(vec![Action::Undo]);
        assert_eq!(read(test.session()), before);
        test.dispatch(vec![Action::Redo]);
        assert_eq!(read(test.session()), expected);

        test.open_control("Small device view");
        expected[35] = 1.;
        assert_eq!(read(test.session()), expected);
        test.until_visible("Case");
        test.dispatch(vec![Action::Undo]);
        expected[35] = 0.;
        assert_eq!(read(test.session()), expected);
    }
}
