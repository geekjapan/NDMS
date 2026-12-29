// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::effect_panel::tests::{self as card, eq_pcm::*};

#[test]
fn f1330_f1433_selection_wheel_and_delete_are_undoable_and_scoped_to_the_plot() {
    for (kind, first, second, stride) in [(0, 100., 300., 5), (13, 120., 800., 10)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        let (initial, edits) = frame(&ctx, &song, card::key(egui::Key::Delete, Modifiers::NONE));
        assert!(edits.is_empty());
        let a = node(&initial, first);
        let b = node(&initial, second);
        drag(
            &ctx,
            &song,
            a - egui::vec2(5., 30.),
            b + egui::vec2(5., 10.),
        );
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 10.),
            modifiers: Modifiers::NONE,
        };
        let edits = frame(&ctx, &song, vec![Event::PointerMoved(b), wheel]).1;
        assert_eq!(edits.len(), 2);
        for i in [stride + 4, 2 * stride + 4] {
            let q = ndms_effects::builtin_parameters(kind).unwrap()[i].default;
            assert!((changed(&edits, i) - f64::from(q) * 1.15).abs() < 1e-6);
        }
        song.apply(song.stamp(), &edits).unwrap();
        let after_q = song.document().manifest().clone();
        let edits = frame(&ctx, &song, card::key(egui::Key::Delete, Modifiers::NONE)).1;
        assert_eq!(edits.len(), 2);
        for i in [stride, 2 * stride] {
            assert_eq!(changed(&edits, i), 0.);
        }
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), after_q);
        song.redo(song.stamp()).unwrap();
        assert_eq!(params(&card::reopen(&song))[stride], 0.);
    }
}

#[test]
fn f1330_f1433_labels_focus_the_matching_field_and_replace_unicode_text() {
    for (kind, hz) in [(0, 300.), (13, 800.)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetEqBandLabel {
                device,
                band: 2,
                expected: String::new(),
                label: "存在感".into(),
            }],
        )
        .unwrap();
        let out = frame(&ctx, &song, vec![]).0;
        let tag = editor::text_position(&out.shapes, "3 存在感");
        assert!(plot(&out).contains(tag));
        assert!((tag.x - node(&out, hz).x).abs() < 1.);
        assert!(frame(&ctx, &song, click(tag)).1.is_empty());
        frame(&ctx, &song, vec![]);
        assert!(ctx.wants_keyboard_input());
        assert!(
            frame(&ctx, &song, card::key(egui::Key::Delete, Modifiers::NONE))
                .1
                .is_empty()
        );
        frame(&ctx, &song, vec![Event::Text("中域 α".into())]);
        let edits = frame(&ctx, &song, card::key(egui::Key::Enter, Modifiers::NONE)).1;
        assert!(
            matches!(&edits[..],[Command::SetEqBandLabel{band:2, label,..}] if label=="中域 α"),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        // Band text is loaded lazily from the saved bundle.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eq.nota");
        ndms_storage::save_as(song.document(), &path).unwrap();
        let after = ProjectSession::new(ndms_project::ProjectDocument::open(&path).unwrap());
        let id = after
            .device_id(after.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        assert_eq!(after.eq_band_labels(id).unwrap()[2], "中域 α");
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.eq_band_labels(device).unwrap()[2], "存在感");
    }
}
