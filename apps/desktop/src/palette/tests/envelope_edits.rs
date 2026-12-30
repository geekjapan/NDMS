// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_session::Command;

fn request(action: AccessAction, target: NodeId) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest {
        action,
        target,
        data: None,
    })
}

fn find(nodes: &[(NodeId, Node)], label: &str) -> NodeId {
    nodes
        .iter()
        .find(|(_, node)| node.label().is_some_and(|text| text.starts_with(label)))
        .unwrap_or_else(|| panic!("Missing {label}"))
        .0
}

fn apply(app: &mut Desktop, ctx: &Context, actions: Vec<Action>) {
    actions
        .into_iter()
        .for_each(|action| app.dispatch(action, ctx));
}

fn clips(app: &Desktop) -> Value {
    let session = &app.workspace.as_ref().unwrap().session;
    session.document().manifest()["tracks"][0]["midiClips"].clone()
}

/// Runs an Edit command from the palette, then lets the editor draw.
fn run(app: &mut Desktop, ctx: &Context, name: &str) -> Vec<Action> {
    open(app, ctx);
    frame(app, ctx, vec![egui::Event::Text(format!("> {name}"))]);
    let (_, actions) = frame(app, ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    apply(app, ctx, actions);
    frame(app, ctx, vec![]).1
}

fn envelope_app(ctx: &Context) -> Desktop {
    let mut app = desktop(ctx);
    let workspace = app.workspace.as_mut().unwrap();
    let mut manifest = workspace.session.document().manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["velocityEnvelope"] = json!([
        {"beat":0.,"value":1.,"curve":0.}, {"beat":1.,"value":0.5,"curve":0.}
    ]);
    let doc = workspace
        .session
        .document()
        .with_manifest(manifest)
        .unwrap();
    let mut workspace = Workspace::new(doc, ctx, false);
    workspace.arrangement.selection = Some(crate::arrangement::Selection {
        track: workspace.session.track_id(0).unwrap(),
        clip: Some(0),
    });
    app.workspace = Some(workspace);
    app.editor_visible = true;
    let (nodes, _) = frame(&mut app, ctx, vec![]);
    let envelopes = find(&nodes, "Envelopes");
    frame(&mut app, ctx, vec![request(AccessAction::Click, envelopes)]);
    app
}

// MainWindow.Commands.cs:35 and EnvelopeKeys.Run: an Edit command goes to the envelope that had
// the keyboard when the palette opened, and to the clips otherwise.
#[test]
fn edit_commands_of_the_palette_act_on_the_envelope_that_had_the_keyboard() {
    let ctx = Context::default();
    let mut app = envelope_app(&ctx);
    let before = clips(&app);

    let actions = run(&mut app, &ctx, "select all envelope points");
    assert!(actions.is_empty());
    // The command above gave the envelope the keyboard. Copy changes nothing.
    assert!(run(&mut app, &ctx, "copy clip").is_empty());
    let actions = run(&mut app, &ctx, "delete clips");
    assert!(
        matches!(actions.as_slice(), [Action::PanelCommands(_, edits)]
            if matches!(edits.as_slice(), [Command::SetClipEnvelope { points, .. }] if points.is_empty())),
    );
    apply(&mut app, &ctx, actions);
    assert!(
        clips(&app)[0]["velocityEnvelope"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    assert_eq!(clips(&app)[0]["notes"], before[0]["notes"]);
    // With no point left it stops here. The clip behind stays.
    frame(&mut app, &ctx, vec![]);
    assert!(run(&mut app, &ctx, "delete clips").is_empty());
    assert_eq!(clips(&app).as_array().unwrap().len(), 1);

    let actions = run(&mut app, &ctx, "paste at playhead");
    assert!(
        matches!(actions.as_slice(), [Action::PanelCommands(_, edits)]
        if matches!(edits.as_slice(), [Command::SetClipEnvelope { points, .. }] if points.len() >= 2))
    );
    apply(&mut app, &ctx, actions);

    // Without the keyboard the clip is meant.
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let notes = find(&nodes, "Edit notes");
    frame(&mut app, &ctx, vec![request(AccessAction::Click, notes)]);
    frame(&mut app, &ctx, vec![]);
    ctx.memory_mut(|memory| {
        if let Some(id) = memory.focused() {
            memory.surrender_focus(id);
        }
    });
    run(&mut app, &ctx, "delete clips");
    assert!(clips(&app).as_array().unwrap().is_empty());
}

// Keys.OwnedBy(e, Actions) in EnvelopeKeys.KeyDown: the keys that the user set work in an
// envelope, and the replaced ones no longer do.
#[test]
fn an_envelope_follows_the_edit_keys_that_the_user_set() {
    let written = |actions: Vec<Action>| match actions.as_slice() {
        [Action::PanelCommands(_, edits)] => match edits.as_slice() {
            [Command::SetClipEnvelope { points, .. }] => points.clone(),
            _ => panic!("{edits:?}"),
        },
        _ => panic!("no envelope edit"),
    };
    // What the keys do before the user changes them.
    let expected = {
        let ctx = Context::default();
        let mut app = envelope_app(&ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![]);
        let roll = find(&nodes, "Piano roll");
        frame(&mut app, &ctx, vec![request(AccessAction::Focus, roll)]);
        let all = key(Key::A, Modifiers::COMMAND);
        assert!(frame(&mut app, &ctx, vec![all]).1.is_empty());
        written(frame(&mut app, &ctx, vec![key(Key::D, Modifiers::COMMAND)]).1)
    };
    assert!(expected.len() > 2);

    let ctx = Context::default();
    let mut app = envelope_app(&ctx);
    let chord = |key| egui::KeyboardShortcut::new(Modifiers::NONE, key);
    app.settings.current = serde_json::from_value(json!({"shortcuts": {
        "edit.selectAll": chord(Key::F6),
        "edit.copy": chord(Key::F7),
        "edit.paste": chord(Key::F8),
        "edit.duplicate": chord(Key::F9)
    }}))
    .unwrap();
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let roll = find(&nodes, "Piano roll");
    frame(&mut app, &ctx, vec![request(AccessAction::Focus, roll)]);
    let mut press = |key_, modifiers| frame(&mut app, &ctx, vec![key(key_, modifiers)]).1;
    for old in [Key::A, Key::D, Key::C, Key::V] {
        assert!(press(old, Modifiers::COMMAND).is_empty(), "{old:?}");
    }
    assert!(press(Key::F6, Modifiers::NONE).is_empty());
    assert!(press(Key::D, Modifiers::COMMAND).is_empty());
    assert!(press(Key::F7, Modifiers::NONE).is_empty());
    assert_eq!(written(press(Key::F9, Modifiers::NONE)), expected);
}
