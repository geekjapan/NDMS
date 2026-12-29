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

impl Headless {
    fn replace(&mut self, label: &str, text: &str) {
        use eframe::egui::{Event, Key, Modifiers};
        self.click(label);
        self.key(Key::A, Modifiers::COMMAND);
        self.frame(vec![Event::Paste(text.into())]);
        self.key(Key::Enter, Modifiers::NONE);
    }
}

#[test]
fn f2379_add_filter_by_keyboard_set_missing_values_and_rewire() {
    use eframe::egui::{Event, Key, Modifiers};
    let mut ui = Headless::new(crate::devices_editor::custom::starter(Kind::Audio));
    ui.click("Start a patch");
    ui.click("Add box");
    ui.frame(vec![Event::Text("audio.lowpass".into())]);
    ui.key(Key::Enter, Modifiers::NONE);
    assert_eq!(ui.graph()["blocks"][2]["id"], "lowpass1");
    ui.click("Validate draft");
    assert!(
        ui.draft()
            .validation
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap_err()
            .contains("lowpass1")
    );
    ui.replace("lowpass1.hz value", "2400");
    ui.replace("lowpass1.q value", "0.8");
    assert_eq!(ui.graph()["blocks"][2]["params"]["hz"], 2400.0);
    assert_eq!(ui.graph()["blocks"][2]["params"]["q"], 0.8);
    ui.drag("out.in input", "lowpass1.x input");
    ui.click("lowpass1.out output");
    ui.click("out.in input");
    ui.click("Validate draft");
    assert_eq!(ui.draft().validation, Some(Ok(())));
    let graph = ui.graph();
    assert_eq!(graph["wires"][1]["from"], "lowpass1.out");
    assert_eq!(graph["wires"][0]["to"], "lowpass1.x");
    for _ in 0..4 {
        ui.click("Undo patch edit");
    }
    assert!(ui.graph()["blocks"][2].get("params").is_none());
    for _ in 0..4 {
        ui.click("Redo patch edit");
    }
    assert_eq!(ui.graph(), graph);
}

#[test]
fn f2379_edit_formula_ports_values_and_wires_without_losing_other_fields() {
    let mut ui = Headless::new(super::SOURCE);
    ui.click("Add box");
    ui.click("Add Formula");
    ui.click("Add input");
    ui.replace("formula1.x1 value", "0.25");
    ui.replace("formula1.x1 input name", "level");
    ui.click("audio.source.out output");
    ui.click("formula1.x input");
    ui.click("formula1.out output");
    ui.click("gain.in input");
    ui.replace("formula1.out output name", "scaled");
    ui.click("formula1 Formula");
    ui.key(eframe::egui::Key::A, eframe::egui::Modifiers::COMMAND);
    ui.frame(vec![eframe::egui::Event::Paste(
        "scaled = x * level".into(),
    )]);
    ui.click("Validate draft");
    assert_eq!(ui.draft().validation, Some(Ok(())));
    let good = ui.graph();
    assert_eq!(good["blocks"][4]["params"]["level"], 0.25);
    assert_eq!(good["wires"][2]["from"], "formula1.scaled");
    assert_eq!(good["wires"][0]["future"], "preserve");
    ui.click("Add output");
    assert!(ui.find("formula1.out1 output").is_some());
    ui.click("Remove formula1.scaled output");
    assert_eq!(ui.graph()["wires"].as_array().unwrap().len(), 2);
    ui.click("Undo patch edit");
    ui.click("Undo patch edit");
    assert_eq!(ui.graph(), good);
    ui.click("Remove formula1.x input");
    assert_eq!(ui.graph()["wires"][1]["from"], "formula1.scaled");
    ui.click("Undo patch edit");
    assert_eq!(ui.graph(), good);
    ui.click("Select level");
    ui.replace("level.value value", "−0.75");
    assert_eq!(ui.graph()["blocks"][1]["params"]["value"], -0.75);
}
