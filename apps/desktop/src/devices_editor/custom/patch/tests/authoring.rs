// SPDX-License-Identifier: AGPL-3.0-only

use super::{Headless, Kind};

#[test]
fn f2379_start_convert_back_and_history_keep_exact_source_for_each_kind() {
    for (kind, wire_kind, count) in [
        (Kind::Audio, "audioEffect", 2),
        (Kind::Midi, "midiEffect", 2),
        (Kind::Instrument, "instrument", 5),
    ] {
        let source = crate::devices_editor::custom::starter(kind);
        let mut ui = Headless::new(source);
        ui.kind = kind;
        ui.click("Start a patch");
        let patch = ui.draft().source.clone();
        assert_eq!(ui.graph()["kind"], wire_kind);
        assert_eq!(ui.graph()["blocks"].as_array().unwrap().len(), count);
        assert!(ui.graph().get("voices").is_none());
        ui.click("Validate draft");
        assert_eq!(ui.draft().validation, Some(Ok(())));
        ui.click("Convert to code");
        let code = ui.draft().source.clone();
        assert!(code.contains("export default device("));
        assert!(ui.draft().validation.is_none());
        ui.click("Validate draft");
        assert_eq!(ui.draft().validation, Some(Ok(())));
        ui.click("Back to the patch");
        assert_eq!(ui.draft().source, patch);
        for revision in [&*code, &patch, source] {
            ui.click("Undo patch edit");
            assert_eq!(ui.draft().source, revision);
        }
        ui.click("Redo patch edit");
        assert_eq!(ui.draft().source, patch);
    }
}

#[test]
fn f2379_palette_selection_move_duplicate_and_delete_are_one_step_each() {
    let mut ui = Headless::new(super::SOURCE);
    ui.click("Add box");
    ui.click("Values");
    assert!(ui.find("Add Gain").is_none());
    ui.click("Add Formula");
    let added = ui.graph();
    assert_eq!(added["blocks"][4]["formula"], "out = x");
    assert_eq!(added["blocks"][4]["id"], "formula1");
    let start = ui.bounds("Select formula1").center();
    let delta = eframe::egui::vec2(48.0, 26.0);
    ui.pointer_drag(start, start + delta);
    let moved = ui.graph();
    assert_ne!(moved["layout"]["formula1"], added["layout"]["formula1"]);
    assert!(
        ui.bounds("Select formula1")
            .center()
            .distance(start + delta)
            < 1.5
    );
    ui.click("Duplicate box");
    let copied = ui.graph();
    assert_eq!(copied["blocks"][5]["inputs"], serde_json::json!(["x"]));
    assert_eq!(copied["blocks"][5]["id"], "formula2");
    assert_eq!(copied["wires"], added["wires"]);
    ui.click("Select gain");
    ui.click("Remove box");
    assert!(ui.graph()["layout"].get("gain").is_none());
    assert_eq!(ui.graph()["wires"], serde_json::json!([]));
    for revision in [copied, moved, added] {
        ui.click("Undo patch edit");
        assert_eq!(ui.graph(), revision);
    }
    ui.click("Undo patch edit");
    assert_eq!(ui.draft().source, super::SOURCE);
    ui.click("Redo patch edit");
    assert_eq!(ui.graph()["blocks"][4]["id"], "formula1");
}
