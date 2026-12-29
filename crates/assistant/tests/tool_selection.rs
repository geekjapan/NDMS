// SPDX-License-Identifier: AGPL-3.0-only
use ndms_assistant::{Mode, ToolDescriptor, ToolSelector};
use serde_json::json;

fn tool(name: &str, read_only: bool) -> ToolDescriptor {
    ToolDescriptor {
        name: name.into(),
        group: "Track".into(),
        description: String::new(),
        schema: json!({"type":"object","properties":{}}),
        read_only,
    }
}

fn names(tools: Vec<&ToolDescriptor>) -> Vec<&str> {
    tools.into_iter().map(|tool| tool.name.as_str()).collect()
}

#[test]
fn word_winners_are_filled_from_hits_then_returned_in_score_order() {
    let mut builtins = vec![
        tool("add_track", false),
        tool("add_track_group", false),
        tool("add_track_device", false),
        tool("add_track_effect", false),
        tool("rename_item", false),
        tool("solo_track", false),
        tool("list_tracks", true),
    ];
    for item in &mut builtins[..4] {
        item.description = "Give the new track a name".into();
    }
    let selector = ToolSelector::new(builtins);
    let request = "name and add track";
    let all = names(selector.rank(request, Mode::Act, 12, &[]));
    assert_eq!(all[0], "add_track");
    assert!(!all[..4].contains(&"rename_item"), "{all:?}");
    let result = names(selector.rank(request, Mode::Act, 4, &[]));
    assert_eq!(result.len(), 4);
    assert!(result.contains(&"rename_item"));
    assert_eq!(
        result,
        all.into_iter()
            .filter(|t| result.contains(t))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        names(selector.rank("track", Mode::Ask, 4, &[])),
        ["list_tracks"]
    );
    assert!(selector.rank("track", Mode::Act, 0, &[]).is_empty());
}

#[test]
fn pick_pins_once_uses_previous_words_and_never_offers_history_or_hidden_tools() {
    let selector = ToolSelector::new(vec![
        tool("get_overview", true),
        tool("search_skills", true),
        tool("get_skill", true),
        tool("undo", false),
        tool("redo", true),
        tool("switch_version", false),
        tool("rename_track", false),
        tool("set_tempo", false),
        tool("list_tracks", true),
    ]);
    let pinned = [
        "undo",
        "redo",
        "switch_version",
        "get_skill",
        "list_tracks",
        "rename_track",
    ];
    let picked = names(selector.pick(
        "bpm",
        Some("undo redo switch version"),
        Mode::Act,
        &pinned,
        &[],
    ));
    assert_eq!(
        picked,
        [
            "get_overview",
            "search_skills",
            "get_skill",
            "list_tracks",
            "rename_track",
            "set_tempo"
        ]
    );
    assert_eq!(
        names(selector.pick("переименуй", None, Mode::Ask, &pinned, &[])),
        &picked[..4]
    );
    assert!(
        names(selector.pick("please", Some("темп"), Mode::Act, &[], &[])).contains(&"set_tempo")
    );
}

#[test]
fn user_tools_are_ranked_separately_and_disappear_when_withdrawn() {
    let selector = ToolSelector::new(vec![tool("set_tempo", false), tool("read_tempo", true)]);
    let mut by_text = tool("user_info", true);
    by_text.description = "Tempo tempo tempo".into();
    let tools = [
        by_text,
        tool("user_tempo", false),
        tool("user_tempo_info", true),
    ];
    assert_eq!(
        names(selector.rank("please bpm", Mode::Act, 3, &tools)),
        ["user_tempo", "set_tempo", "read_tempo"]
    );
    assert_eq!(
        names(selector.rank("tempo", Mode::Ask, 6, &tools)),
        ["user_tempo_info", "user_info", "read_tempo"]
    );
    assert_eq!(
        names(selector.rank("tempo", Mode::Ask, 6, &[])),
        ["read_tempo"]
    );
    assert!(selector.rank("please", Mode::Act, 6, &tools).is_empty());
}

#[test]
fn parameter_names_and_descriptions_are_searchable() {
    let mut tool = tool("adjust", false);
    tool.schema = json!({"properties":{"slope":{"description":"Filter steepness"}}});
    let selector = ToolSelector::new(vec![tool]);
    for query in ["slope", "steepness"] {
        assert_eq!(names(selector.rank(query, Mode::Act, 1, &[])), ["adjust"]);
    }
}
