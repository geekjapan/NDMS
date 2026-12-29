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
    fn shows_text(&mut self, label: &str) -> bool {
        self.frame(vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some(label))
    }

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

#[test]
fn f2379_rename_and_remove_parameters_keep_card_endpoints_and_unknown_data_consistent() {
    use serde_json::json;
    let graph = json!({
        "format":"nota.patch","formatVersion":1,"kind":"audioEffect",
        "blocks":[{"id":"control.one","type":"param.out","params":{"ids":["level"]}},
                  {"id":"out","type":"audio.out"}],
        "params":[{"id":"level","default":0.5,"curve":"linear","future":true}],
        "wires":[{"from":"control.one.level","to":"out.in","future":42}],
        "card":{"controls":[{"type":"knob","param":"level","x":8,"y":8,"future":"keep"},
                           {"type":"label","text":"dB","x":96,"y":8}],
                "sections":[{"title":"Volume","params":["level"]}]}
    });
    let mut ui = Headless::new(&graph.to_string());
    ui.replace("level name", "amount");
    ui.replace("amount min", "-30");
    ui.replace("amount max", "12");
    ui.replace("amount default", "-6");
    ui.replace("amount unit", "dB");
    ui.click("Validate draft");
    assert_eq!(ui.draft().validation, Some(Ok(())));
    let edited = ui.graph();
    assert_eq!(edited["blocks"][0]["params"]["ids"], json!(["amount"]));
    assert_eq!(edited["wires"][0]["from"], "control.one.amount");
    assert_eq!(edited["wires"][0]["future"], 42);
    assert_eq!(edited["card"]["controls"][0]["param"], "amount");
    assert_eq!(edited["card"]["controls"][0]["future"], "keep");
    assert_eq!(edited["card"]["sections"][0]["params"][0], "amount");
    assert_eq!(edited["params"][0]["future"], true);
    ui.click("Convert to code");
    assert!(ui.draft().source.contains("amount: db(-6, -30, 12)"));
    ui.click("Validate draft");
    assert_eq!(ui.draft().validation, Some(Ok(())));
    ui.click("Back to the patch");
    ui.click("Remove parameter amount");
    assert_eq!(ui.graph()["wires"], json!([]));
    assert_eq!(ui.graph()["blocks"][0]["params"]["ids"], json!([]));
    assert_eq!(
        ui.graph()["card"]["controls"],
        json!([graph["card"]["controls"][1]])
    );
    ui.click("Validate draft");
    assert_eq!(ui.draft().validation, Some(Ok(())));
    ui.click("Undo patch edit");
    assert_eq!(ui.graph(), edited);
    ui.click("Add parameter");
    assert_eq!(ui.graph()["params"][1]["id"], "p1");
    assert!(ui.control("Redo patch edit").1.is_disabled());
    ui.click("Add box");
    ui.click("Add Parameters");
    assert!(ui.find("out1.p1 output").is_some());
}

#[test]
fn f2379_new_parameter_drives_the_parameters_box_and_has_a_recoverable_limit() {
    let mut ui = Headless::new(super::SOURCE);
    ui.click("Add box");
    ui.click("Add Parameters");
    ui.click("Add parameter");
    ui.click("out1.p1 output");
    ui.click("gain.amount input");
    ui.replace("p1 name", "mix");
    let edited = ui.graph();
    assert!(edited.get("card").is_none());
    assert!(edited["blocks"][4].get("params").is_none());
    assert_eq!(edited["wires"][1]["from"], "out1.mix");
    ui.click("Validate draft");
    assert_eq!(ui.draft().validation, Some(Ok(())));
    let mut full = edited;
    full["params"] = (1..=64)
        .map(|n| serde_json::json!({"id": format!("p{n}")}))
        .collect();
    let mut ui = Headless::new(&full.to_string());
    ui.click("Add parameter");
    assert_eq!(ui.graph(), full);
    assert!(ui.control("Undo patch edit").1.is_disabled());
}

#[test]
fn f2379_invalid_formula_and_wire_reveal_the_problem_and_block_saving() {
    use serde_json::json;
    let mut graph = json!({
        "format":"nota.patch","formatVersion":1,"kind":"audioEffect",
        "blocks":[{"id":"f.x","type":"formula","outputs":["out"],"formula":"let phase = 0\nout = sinn(phase)"},
                  {"id":"out","type":"audio.out"}],
        "layout":{"f.x":[4200,0],"out":[0,0]},
        "wires":[{"from":"f.x.out","to":"out.in"}],
    });
    let mut ui = Headless::new(&graph.to_string());
    ui.click("Validate draft");
    assert!(
        ui.draft()
            .validation
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap_err()
            .contains("line 2, column 7: f.x:")
    );
    assert!(ui.control("Save source").1.is_disabled());
    ui.click("Show problem in f.x");
    assert!(ui.find("f.x Formula").is_some());
    ui.click("f.x Formula");
    ui.key(eframe::egui::Key::A, eframe::egui::Modifiers::COMMAND);
    ui.frame(vec![eframe::egui::Event::Paste("out = 0.25".into())]);
    ui.click("Validate draft");
    assert_eq!(ui.draft().validation, Some(Ok(())));
    assert!(ui.find("Show problem in f.x").is_none());
    graph["wires"][0]["to"] = "out.missing".into();
    let mut ui = Headless::new(&graph.to_string());
    ui.click("Convert to code");
    assert_eq!(ui.graph(), graph);
    ui.click("Show problem in out");
    assert!(ui.find("Remove box").is_some());
}

#[test]
fn f2379_draft_diff_counts_boxes_and_wire_changes_but_ignores_positions() {
    let mut ui = Headless::new(super::SOURCE);
    let start = ui.bounds("Select gain").center();
    ui.pointer_drag(start, start + eframe::egui::vec2(13.0, 19.0));
    let summary = "0 new · 1 changed · 0 removed · 0 wire changes";
    assert!(!ui.shows_text(summary));
    ui.replace("gain.amount value", "0.375");
    assert_eq!(ui.graph()["blocks"][2]["params"]["amount"], 0.375);
    assert!(ui.shows_text(summary));
    ui.click("Duplicate box");
    ui.click("Select gain");
    ui.click("Remove box");
    assert!(ui.shows_text("1 new · 0 changed · 1 removed · 1 wire changes"));
    ui.click("Undo patch edit");
    ui.click("Undo patch edit");
    assert!(ui.shows_text(summary));
}

#[test]
fn f2379_box_keyboard_commands_stay_in_the_draft_and_leave_text_undo_alone() {
    use eframe::egui::{Key, Modifiers};
    let mut ui = Headless::new(super::SOURCE);
    ui.click("Select gain");
    ui.key(Key::D, Modifiers::COMMAND);
    assert_eq!(ui.graph()["blocks"][4]["id"], "gain1");
    let copied = ui.graph();
    ui.key(Key::Delete, Modifiers::NONE);
    assert_eq!(ui.graph()["blocks"].as_array().unwrap().len(), 4);
    ui.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(ui.graph(), copied);
    ui.key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(ui.graph()["blocks"].as_array().unwrap().len(), 4);
    ui.key(Key::Z, Modifiers::COMMAND);
    ui.click("Find patch nodes");
    ui.frame(vec![eframe::egui::Event::Text("level".into())]);
    ui.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(ui.graph(), copied);
}

#[test]
fn f2379_script_box_and_code_preview_are_read_only_and_preserve_draft_validation() {
    let source = crate::devices_editor::custom::starter(Kind::Audio);
    let mut ui = Headless::new(source);
    ui.click("Validate draft");
    ui.click("Show script box");
    ui.click("Select source");
    ui.click("Zoom in");
    assert!(ui.find("Remove box").is_none());
    assert_eq!(ui.draft().source, source);
    assert_eq!(ui.draft().validation, Some(Ok(())));
    ui.click("Start a patch");
    ui.click("Validate draft");
    let patch = ui.draft().source.clone();
    ui.click("Preview DSP code");
    ui.click("Convert to code");
    let code = ui.draft().source.clone();
    assert!(code.contains("return [$left, $right]"));
    ui.click("Undo patch edit");
    assert_eq!(ui.draft().source, patch);
    ui.click("Undo patch edit");
    assert_eq!(ui.draft().source, source);
}

#[test]
fn f2379_drop_on_an_empty_board_then_add_and_remove_io_without_touching_extras() {
    let mut ui = Headless::new(
        r#"{"format":"nota.patch","kind":"audioEffect","formatVersion":1,"extra":true}"#,
    );
    ui.click("Add box");
    let button = ui.bounds("Add Audio in").center();
    let board = ui.bounds("Patch board");
    let drop = board.center() - eframe::egui::vec2(140.0, 20.0);
    ui.pointer_drag(button, drop);
    assert_eq!(ui.graph()["layout"]["in1"], serde_json::json!([-140, -20]));
    ui.click("Add box");
    ui.click("Add Audio out");
    ui.click("in1.out output");
    ui.click("out1.in input");
    ui.click("Validate draft");
    assert_eq!(ui.draft().validation, Some(Ok(())));
    let connected = ui.graph();
    ui.click("Select in1");
    ui.click("Remove box");
    assert_eq!(ui.graph()["wires"], serde_json::json!([]));
    assert_eq!(ui.graph()["extra"], true);
    ui.click("Undo patch edit");
    assert_eq!(ui.graph(), connected);
}

#[test]
fn f2379_clear_instrument_voices_omits_the_key_and_restores_the_default() {
    use eframe::egui::{Key, Modifiers};
    let mut ui = Headless::new(crate::devices_editor::custom::starter(Kind::Instrument));
    ui.kind = Kind::Instrument;
    ui.click("Start a patch");
    let original = ui.graph();
    ui.replace("Patch voices", "16");
    let changed = ui.graph();
    assert_eq!(changed["voices"], 16);
    ui.click("Convert to code");
    assert!(ui.draft().source.contains("voices: 16,"));
    ui.click("Back to the patch");
    ui.replace("Patch voices", "65");
    assert_eq!(ui.graph(), changed);
    ui.click("Patch voices");
    ui.key(Key::A, Modifiers::COMMAND);
    ui.key(Key::Backspace, Modifiers::NONE);
    ui.key(Key::Enter, Modifiers::NONE);
    assert_eq!(ui.graph(), original);
    ui.click("Undo patch edit");
    assert_eq!(ui.graph(), changed);
    ui.click("Redo patch edit");
    assert_eq!(ui.graph(), original);
    ui.click("Convert to code");
    assert!(ui.draft().source.contains("voices: 8,"));
}

#[test]
fn f2379_large_graph_rejects_extra_boxes_and_wires_without_dirtying_the_draft() {
    use serde_json::json;
    let mut graph = json!({
        "format":"nota.patch","formatVersion":1,"kind":"audioEffect",
        "blocks":[{"id":"n","type":"value.number"},{"id":"out","type":"audio.out"}],
        "layout":{"n":[0,200],"out":[200,200]}, "wires":[]
    });
    let ports: Vec<_> = (0..32).map(|i| format!("x{i}")).collect();
    for index in 0..510 {
        let id = format!("b{index}");
        let block = if index < 64 {
            for port in &ports {
                graph["wires"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"from":"n.out","to":format!("{id}.{port}")}));
            }
            json!({"type":"formula","id":id,"inputs":ports,"outputs":["out"],"formula":"out = x0"})
        } else {
            json!({"type":"value.number","id":id})
        };
        graph["blocks"].as_array_mut().unwrap().push(block);
        graph["layout"][&id] = json!([400, 0]);
    }
    assert_eq!(graph["blocks"].as_array().unwrap().len(), 512);
    assert_eq!(graph["wires"].as_array().unwrap().len(), 2048);
    let original = graph.to_string();
    let mut ui = Headless::new(&original);
    let limit =
        "line 1, column 1: A device patch has at most 512 boxes, 2048 wires and 64 parameters";
    ui.click("Select n");
    ui.click("Duplicate box");
    assert!(ui.shows_text(limit));
    assert_eq!(ui.draft().source, original);
    assert!(ui.find("n.value value").is_some());
    ui.click("n.out output");
    assert!(!ui.shows_text(limit));
    ui.click("out.in input");
    assert!(ui.shows_text(limit));
    assert_eq!(ui.draft().source, original);
    assert!(ui.control("Undo patch edit").1.is_disabled());
}

#[test]
fn f2379_input_history_survives_more_than_32_changes_and_a_wire_edit() {
    let mut ui = Headless::new(super::SOURCE);
    ui.click("Select gain");
    for n in 1..=35 {
        ui.replace("gain.amount value", &format!("0.{n:02}"));
    }
    ui.click("Disconnect");
    let last = ui.draft().source.clone();
    for _ in 0..36 {
        ui.click("Undo patch edit");
    }
    assert_eq!(ui.draft().source, super::SOURCE);
    for _ in 0..36 {
        ui.click("Redo patch edit");
    }
    assert_eq!(ui.draft().source, last);
}

#[test]
fn f2379_script_edit_keeps_the_card_and_back_restores_it_after_conversion() {
    use eframe::egui::{Event, Key, Modifiers};
    let card = serde_json::json!({"controls":[{"type":"label","text":"Source","x":8,"y":8}]});
    let source = crate::devices_editor::custom::starter(Kind::Audio);
    let wrapped =
        ndms_session::device_patch::faceplate::write(source, Kind::Audio, card.clone()).unwrap();
    let mut ui = Headless::new(&wrapped);
    assert!(
        ui.shows_text(
            "Converting to code drops the separate card. Edit the Script box to keep it."
        )
    );
    ui.click("Select source");
    ui.click("source Script source");
    ui.key(Key::A, Modifiers::COMMAND);
    let changed = source.replace("[left, right]", "[right, left]");
    ui.frame(vec![Event::Paste(changed.clone())]);
    ui.click("Validate draft");
    assert_eq!(ui.draft().validation, Some(Ok(())));
    assert_eq!(ui.graph()["blocks"][0]["source"], changed);
    assert_eq!(ui.graph()["card"], card);
    let patch = ui.draft().source.clone();
    ui.click("Convert to code");
    assert_eq!(ui.draft().source.trim(), changed.trim());
    ui.click("Back to the patch");
    assert_eq!(ui.draft().source, patch);
    for _ in 0..3 {
        ui.click("Undo patch edit");
    }
    assert_eq!(ui.draft().source, wrapped);
}
