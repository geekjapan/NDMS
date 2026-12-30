// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use eframe::App;
use egui::{Event, ImeEvent, Modifiers, RawInput, Shape};

fn desktop(ctx: &Context) -> Desktop {
    install_offscreen(ctx, false);
    let mut app = Desktop::empty(None, vec![]);
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "name": "Lead"}],
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(document, ctx, false));
    app
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn preedit(text: &str) -> Vec<Event> {
    vec![
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit(text.into())),
    ]
}

fn shown(output: &egui::FullOutput, text: &str) -> Option<egui::Pos2> {
    output.shapes.iter().find_map(|paint| match &paint.shape {
        Shape::Text(shape) if shape.galley.text() == text => {
            Some(shape.visual_bounding_rect().center())
        }
        _ => None,
    })
}

fn frame(
    ctx: &Context,
    app: &mut Desktop,
    events: Vec<Event>,
    focused: bool,
) -> (egui::FullOutput, Vec<Action>) {
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
        events,
        focused,
        ..Default::default()
    };
    app.raw_input_hook(ctx, &mut input);
    let mut actions = Vec::new();
    let output = ctx.run(input, |ctx| {
        app.shortcuts(ctx, &mut actions);
        if app.browser_visible {
            app.browser_panel(ctx, &mut Vec::new());
        }
        app.dialog(ctx, &mut actions);
    });
    (output, actions)
}

#[test]
fn ime_track_rename_keeps_focus_until_a_separate_enter_applies_the_command() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(Action::SelectTrack(track), &ctx);
    let (_, actions) = frame(&ctx, &mut app, vec![key(Key::F2, Modifiers::NONE)], true);
    assert!(matches!(actions.as_slice(), [Action::Rename]));
    for action in actions {
        app.dispatch(action, &ctx);
    }
    frame(&ctx, &mut app, vec![], true);
    let (output, _) = frame(&ctx, &mut app, preedit("にほん"), true);
    assert!(shown(&output, "Leadにほん").is_some());
    let (output, actions) = frame(
        &ctx,
        &mut app,
        vec![key(Key::Space, Modifiers::NONE), Event::Text(" ".into())],
        true,
    );
    assert!(actions.is_empty());
    assert!(
        shown(&output, "Leadにほん").is_some(),
        "Space keeps the marked text"
    );

    let (output, actions) = frame(
        &ctx,
        &mut app,
        vec![
            Event::Ime(ImeEvent::Disabled),
            key(Key::Escape, Modifiers::NONE),
        ],
        true,
    );
    assert!(actions.is_empty());
    assert!(
        output.platform_output.ime.is_some(),
        "Escape cancels conversion and keeps focus"
    );
    assert!(shown(&output, "Lead").is_some());

    frame(&ctx, &mut app, preedit("にほん"), true);
    let (output, actions) = frame(
        &ctx,
        &mut app,
        vec![
            Event::Ime(ImeEvent::Disabled),
            Event::Ime(ImeEvent::Commit("日本".into())),
            Event::Ime(ImeEvent::Disabled),
            key(Key::Enter, Modifiers::NONE),
        ],
        true,
    );
    assert!(
        actions.is_empty(),
        "IME confirmation cannot rename or start transport"
    );
    assert!(
        output.platform_output.ime.is_some(),
        "IME confirmation keeps focus"
    );
    assert!(shown(&output, "Lead日本").is_some());

    let (output, actions) = frame(&ctx, &mut app, vec![key(Key::Enter, Modifiers::NONE)], true);
    assert!(output.platform_output.ime.is_none());
    assert!(matches!(actions.as_slice(), [Action::Commands(_)]));
    for action in actions {
        app.dispatch(action, &ctx);
    }
    let manifest = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest();
    assert_eq!(manifest["tracks"][0]["name"], "Lead日本");
}

#[test]
fn ime_search_filters_unicode_and_keeps_shortcuts_with_their_focus_owner() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.browser = crate::browser::BrowserState::synthetic_preview();
    app.browser_visible = true;
    let (output, _) = frame(&ctx, &mut app, vec![], true);
    assert!(shown(&output, "Air.wav").is_some());
    let pos = shown(&output, "Search files and tags").unwrap();
    for pressed in [true, false] {
        frame(
            &ctx,
            &mut app,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
            true,
        );
    }
    let (_, actions) = frame(&ctx, &mut app, vec![key(Key::F11, Modifiers::NONE)], true);
    assert!(actions.is_empty(), "F11 respects text focus");
    let (output, _) = frame(&ctx, &mut app, preedit("がらす"), true);
    assert!(shown(&output, "がらす").is_some());
    assert!(shown(&output, "Glass.wav").is_none());
    let (output, actions) = frame(
        &ctx,
        &mut app,
        vec![
            key(Key::S, Modifiers::COMMAND),
            key(Key::Space, Modifiers::NONE),
            key(Key::Space, Modifiers::SHIFT),
        ],
        true,
    );
    assert!(actions.is_empty());
    assert!(output.platform_output.ime.is_some());
    let (output, actions) = frame(
        &ctx,
        &mut app,
        vec![
            Event::Ime(ImeEvent::Commit("Ｇｌａｓｓ".into())),
            Event::Ime(ImeEvent::Disabled),
            key(Key::F11, Modifiers::NONE),
            key(Key::Enter, Modifiers::NONE),
        ],
        true,
    );
    assert!(actions.is_empty());
    assert!(output.platform_output.ime.is_some());
    assert!(shown(&output, "Ｇｌａｓｓ").is_some());
    assert!(shown(&output, "Glass.wav").is_some());
    assert!(shown(&output, "Air.wav").is_none());

    frame(&ctx, &mut app, preedit("てすと"), true);
    frame(&ctx, &mut app, vec![Event::WindowFocused(false)], false);
    let (output, actions) = frame(&ctx, &mut app, vec![Event::WindowFocused(true)], true);
    assert!(actions.is_empty());
    assert!(
        shown(&output, "Ｇｌａｓｓ").is_some(),
        "window blur cancels marked text"
    );
    assert!(shown(&output, "Glass.wav").is_some());

    let (_, actions) = frame(&ctx, &mut app, vec![key(Key::S, Modifiers::COMMAND)], true);
    assert!(matches!(actions.as_slice(), [Action::Save]));
    let (_, actions) = frame(&ctx, &mut app, vec![key(Key::Space, Modifiers::NONE)], true);
    assert!(matches!(actions.as_slice(), [Action::PlayStop]));
}

#[test]
fn f0120_shift_space_pauses_at_the_playhead_and_space_stops_at_the_anchor() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.dispatch(Action::Seek(2.0), &ctx);
    app.playback.playing = true;
    app.playback.beat = 3.0;

    let (_, actions) = frame(
        &ctx,
        &mut app,
        vec![key(Key::Space, Modifiers::SHIFT)],
        true,
    );
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert!(!app.playback.playing, "Shift+Space pauses playback");
    assert_eq!(app.playback.beat, 3.0);
    let mut release = key(Key::Space, Modifiers::SHIFT);
    if let Event::Key { pressed, .. } = &mut release {
        *pressed = false;
    }
    frame(&ctx, &mut app, vec![release], true);

    app.playback.playing = true;
    app.playback.beat = 5.0;
    let (_, actions) = frame(&ctx, &mut app, vec![key(Key::Space, Modifiers::NONE)], true);
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert!(!app.playback.playing, "Space stops playback");
    assert_eq!(app.playback.beat, 3.0, "pausing moved the launch anchor");

    let (_, actions) = frame(&ctx, &mut app, vec![key(Key::Enter, Modifiers::NONE)], true);
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert_eq!(app.playback.beat, 0.0);
}

/// X11 reports the end of text input together with the first key pressed after a text field.
#[test]
fn f2043_the_first_key_after_a_text_field_runs_its_command() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let ended = || Event::Ime(ImeEvent::Disabled);
    let space = || key(Key::Space, Modifiers::NONE);
    frame(&ctx, &mut app, vec![], true);
    let (_, actions) = frame(&ctx, &mut app, vec![ended(), space()], true);
    assert!(matches!(actions.as_slice(), [Action::PlayStop]));

    // The keys of a composition stay with it, also in the frame that ends it.
    frame(&ctx, &mut app, preedit("に"), true);
    let (_, actions) = frame(&ctx, &mut app, vec![ended(), space()], true);
    assert!(actions.is_empty());

    let accepts = |events| {
        let mut accepts = false;
        let input = RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            accepts = ctx.input(crate::settings::editor_keys::accept_input);
        });
        accepts
    };
    assert!(accepts(vec![ended(), space()]));
    assert!(!accepts(vec![
        Event::Ime(ImeEvent::Commit("日".into())),
        ended(),
        space()
    ]));
}
