// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use serde_json::{Value, json};

use crate::arrangement::{ClipClipboardAction, ClipEdit};
use crate::settings::Shortcut;
use crate::song::array;
use crate::studio::SessionSelection;
use crate::{Action, Desktop, View, Workspace, theme};
use ndms_session::ProjectSession;

fn midi(name: &str, start: f64) -> Value {
    json!({"name": name, "startBeat": start, "lengthBeats": 2,
        "notes": [{"pitch": 60, "start": 0, "length": 1, "velocity": 0.8}]})
}

/// Keys plays B after A; Bass plays C. Keys holds a slot in scene 2.
fn desktop(ctx: &Context) -> Desktop {
    theme::install_offscreen(ctx, false);
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "tracks": [
                {"type": 1, "name": "Keys", "midiClips": [midi("B", 4.), midi("A", 0.)],
                 "sessionSlots": [{"scene": 1, "name": "Old", "lengthBeats": 1, "notes": []}]},
                {"type": 0, "name": "Vocal"},
                {"type": 1, "name": "Bass", "midiClips": [midi("C", 0.)]}
            ]
        }))
        .unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.show_welcome = false;
    app
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn manifest(app: &Desktop) -> Value {
    session(app).document().manifest().clone()
}

/// The clips of an arrangement track or its slots, as (beat or scene, name).
fn names(app: &Desktop, track: usize, list: &str, place: &str) -> Vec<(f64, String)> {
    let mut rows: Vec<_> = array(&manifest(app)["tracks"][track][list])
        .iter()
        .map(|row| {
            let name = row["name"].as_str().unwrap_or_default();
            (row[place].as_f64().unwrap_or(0.), name.to_owned())
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows
}

fn slots(app: &Desktop, track: usize) -> Vec<(f64, String)> {
    names(app, track, "sessionSlots", "scene")
}

fn clips(app: &Desktop, track: usize) -> Vec<(f64, String)> {
    names(app, track, "midiClips", "startBeat")
}

fn named(rows: &[(f64, &str)]) -> Vec<(f64, String)> {
    rows.iter()
        .map(|&(at, name)| (at, name.to_owned()))
        .collect()
}

fn take_all(app: &mut Desktop, ctx: &Context, action: ClipClipboardAction) {
    app.view = View::Arrangement;
    let stamp = session(app).stamp();
    app.dispatch(Action::ClipEdit(stamp, ClipEdit::SelectAll), ctx);
    app.dispatch(Action::ClipClipboard(action), ctx);
}

fn slot_edit(app: &mut Desktop, ctx: &Context, at: SessionSelection, id: Shortcut) {
    app.view = View::Session;
    let session = &app.workspace.as_ref().unwrap().session;
    app.studio.set_session_selection(session, at);
    let stamp = session.stamp();
    app.dispatch(Action::SessionEdit(stamp, id), ctx);
}

fn slot(app: &Desktop, track: usize, scene: usize) -> SessionSelection {
    let track = session(app).track_id(track).unwrap();
    SessionSelection::Slot { track, scene }
}

#[test]
fn arrangement_clips_paste_down_the_slots_from_the_selected_one() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let before = manifest(&app);
    take_all(&mut app, &ctx, ClipClipboardAction::Copy);
    let at = slot(&app, 0, 1);
    slot_edit(&mut app, &ctx, at, Shortcut::EditPaste);

    assert_eq!(slots(&app, 0), named(&[(1., "A"), (2., "B")]));
    assert_eq!(slots(&app, 2), named(&[(1., "C")]));
    let after = manifest(&app);
    assert_eq!(after["sceneCount"], 3);
    let pasted = array(&after["tracks"][0]["sessionSlots"])
        .iter()
        .find(|slot| slot["scene"] == 1)
        .unwrap();
    assert_eq!(pasted["lengthBeats"], 2.);
    assert_eq!(pasted["notes"], midi("A", 0.)["notes"]);
    assert!(pasted["startBeat"].is_null());
    assert_eq!(
        after["tracks"][0]["midiClips"],
        before["tracks"][0]["midiClips"]
    );
    assert_eq!(app.studio.session_selection(session(&app)), Some(at));
    let notice = app.notice.as_ref().unwrap();
    assert!(!notice.error);
    assert_eq!(notice.message, "Pasted 3 clips from the Arrangement");

    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), before);
}

#[test]
fn a_scene_row_takes_the_clips_on_their_own_tracks_even_after_a_cut() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    take_all(&mut app, &ctx, ClipClipboardAction::Cut);
    assert!(clips(&app, 0).is_empty() && clips(&app, 2).is_empty());
    slot_edit(
        &mut app,
        &ctx,
        SessionSelection::Scene(0),
        Shortcut::EditPaste,
    );
    assert_eq!(slots(&app, 0), named(&[(0., "A"), (1., "B")]));
    assert_eq!(slots(&app, 2), named(&[(0., "C")]));
    assert_eq!(manifest(&app)["sceneCount"], 2);
    assert_eq!(
        app.studio.session_selection(session(&app)),
        Some(SessionSelection::Scene(0))
    );
}

#[test]
fn the_top_track_lands_on_the_selected_column_and_clips_that_do_not_fit_stay_out() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    take_all(&mut app, &ctx, ClipClipboardAction::Copy);
    let at = slot(&app, 2, 0);
    slot_edit(&mut app, &ctx, at, Shortcut::EditPaste);
    assert_eq!(slots(&app, 0), named(&[(1., "Old")]));
    assert_eq!(slots(&app, 2), named(&[(0., "A"), (1., "B")]));

    let before = manifest(&app);
    take_all(&mut app, &ctx, ClipClipboardAction::Copy);
    let at = slot(&app, 1, 0);
    slot_edit(&mut app, &ctx, at, Shortcut::EditPaste);
    assert_eq!(manifest(&app), before, "a MIDI clip has no audio slot");
    assert_eq!(
        app.notice.as_ref().unwrap().message,
        "Paste a MIDI clip onto an instrument track, or an audio clip onto an audio track."
    );
}

#[test]
fn the_last_copy_in_either_view_is_what_paste_takes() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    take_all(&mut app, &ctx, ClipClipboardAction::Copy);
    let old = slot(&app, 0, 1);
    slot_edit(&mut app, &ctx, old, Shortcut::EditCopy);

    let bass = session(&app).track_id(2).unwrap();
    app.view = View::Arrangement;
    app.workspace.as_mut().unwrap().arrangement.select(bass);
    app.dispatch(Action::Seek(8.), &ctx);
    app.dispatch(Action::ClipClipboard(ClipClipboardAction::Paste), &ctx);
    assert_eq!(clips(&app, 2), named(&[(0., "C"), (8., "Old")]));
    assert_eq!(clips(&app, 0), named(&[(0., "A"), (4., "B")]));
    assert_eq!(slots(&app, 0), named(&[(1., "Old")]));

    take_all(&mut app, &ctx, ClipClipboardAction::Copy);
    let at = slot(&app, 0, 0);
    slot_edit(&mut app, &ctx, at, Shortcut::EditPaste);
    assert_eq!(slots(&app, 0), named(&[(0., "A"), (1., "B")]));
}

#[test]
fn a_cut_slot_moves_onto_the_timeline_once_in_one_undo_step() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let before = manifest(&app);
    let old = slot(&app, 0, 1);
    slot_edit(&mut app, &ctx, old, Shortcut::EditCut);
    assert_eq!(manifest(&app), before);

    app.view = View::Arrangement;
    app.workspace.as_mut().unwrap().arrangement.select_master();
    app.dispatch(Action::Seek(8.), &ctx);
    let paste = Action::ClipClipboard(ClipClipboardAction::Paste);
    app.dispatch(paste, &ctx);
    assert_eq!(clips(&app, 0), named(&[(0., "A"), (4., "B"), (8., "Old")]));
    assert!(slots(&app, 0).is_empty());
    let moved = manifest(&app);
    let paste = Action::ClipClipboard(ClipClipboardAction::Paste);
    app.dispatch(paste, &ctx);
    assert_eq!(manifest(&app), moved, "a cut pastes once");
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), before);
}

#[test]
fn a_pasted_block_moves_past_the_clips_in_its_way_as_one() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    take_all(&mut app, &ctx, ClipClipboardAction::Copy);
    let before = manifest(&app);
    let keys = session(&app).track_id(0).unwrap();
    app.workspace.as_mut().unwrap().arrangement.select(keys);
    app.dispatch(Action::Seek(3.), &ctx);
    app.dispatch(Action::ClipClipboard(ClipClipboardAction::Paste), &ctx);

    // At beat 3 A would cover B, so the block moves to beat 6. C had room but moves along.
    let row = [(0., "A"), (4., "B"), (6., "A"), (10., "B")];
    assert_eq!(clips(&app, 0), named(&row));
    assert_eq!(clips(&app, 2), named(&[(0., "C"), (6., "C")]));
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), before);
}

#[test]
fn the_paste_becomes_the_selection_and_a_second_one_follows_it() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    take_all(&mut app, &ctx, ClipClipboardAction::Copy);
    for _ in 0..2 {
        app.dispatch(Action::Seek(8.), &ctx);
        app.dispatch(Action::ClipClipboard(ClipClipboardAction::Paste), &ctx);
    }
    let row = [
        (0., "A"),
        (4., "B"),
        (8., "A"),
        (10., "A"),
        (12., "B"),
        (14., "B"),
    ];
    assert_eq!(clips(&app, 0), named(&row));

    let stamp = session(&app).stamp();
    app.dispatch(Action::ClipEdit(stamp, ClipEdit::Delete), &ctx);
    let row = [(0., "A"), (4., "B"), (8., "A"), (12., "B")];
    assert_eq!(clips(&app, 0), named(&row));
    assert_eq!(clips(&app, 2), named(&[(0., "C"), (8., "C")]));
}

#[test]
fn clips_go_back_to_their_own_tracks_when_no_clip_track_is_selected() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    take_all(&mut app, &ctx, ClipClipboardAction::Cut);
    app.workspace.as_mut().unwrap().arrangement.select_master();
    app.dispatch(Action::Seek(8.), &ctx);
    app.dispatch(Action::ClipClipboard(ClipClipboardAction::Paste), &ctx);
    assert_eq!(clips(&app, 0), named(&[(8., "A"), (12., "B")]));
    assert_eq!(clips(&app, 2), named(&[(8., "C")]));
}

#[test]
fn a_block_leaves_out_the_clips_its_tracks_cannot_hold() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    take_all(&mut app, &ctx, ClipClipboardAction::Copy);
    let paste_on = |app: &mut Desktop, track| {
        let track = session(app).track_id(track).unwrap();
        app.workspace.as_mut().unwrap().arrangement.select(track);
        app.dispatch(Action::Seek(8.), &ctx);
        app.dispatch(Action::ClipClipboard(ClipClipboardAction::Paste), &ctx);
    };
    paste_on(&mut app, 2);
    let row = [(0., "C"), (8., "A"), (12., "B")];
    assert_eq!(clips(&app, 2), named(&row));

    let before = manifest(&app);
    paste_on(&mut app, 1);
    assert_eq!(manifest(&app), before, "an audio track holds none of them");
    assert_eq!(
        app.notice.as_ref().unwrap().message,
        "Paste a MIDI clip onto an instrument track, or an audio clip onto an audio track."
    );
}

#[test]
fn a_slot_copied_across_never_covers_a_clip() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.dispatch(Action::Seek(1.), &ctx);
    let old = slot(&app, 0, 1);
    slot_edit(&mut app, &ctx, old, Shortcut::EditCopyAcross);
    assert_eq!(clips(&app, 0), named(&[(0., "A"), (2., "Old"), (4., "B")]));
    let notice = &app.notice.as_ref().unwrap().message;
    assert_eq!(notice, "Copied 1 clip to the Arrangement");

    app.dispatch(Action::Undo, &ctx);
    let scene = SessionSelection::Scene(1);
    slot_edit(&mut app, &ctx, scene, Shortcut::EditCopyAcross);
    assert_eq!(clips(&app, 0), named(&[(0., "A"), (2., "Old"), (4., "B")]));
}

#[test]
fn ctrl_v_pastes_clips_while_the_system_clipboard_is_empty() {
    use eframe::egui::{Event, ImeEvent, Key, Modifiers, RawInput, Rect, pos2, vec2};

    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let v_up = |modifiers| Event::Key {
        key: Key::V,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers,
    };
    let frame_with = |app: &mut Desktop, modifiers, events| {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1440., 1000.))),
            modifiers,
            focused: true,
            events,
            ..Default::default()
        };
        eframe::App::raw_input_hook(app, &ctx, &mut input);
        let _ = ctx.run(input, |ctx| {
            eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest());
        });
    };
    let frame = |app: &mut Desktop, events| frame_with(app, Modifiers::COMMAND, events);
    frame(&mut app, vec![]);
    let at = slot(&app, 0, 1);
    slot_edit(&mut app, &ctx, at, Shortcut::EditCopy);
    let bass = slot(&app, 2, 0);
    app.studio
        .set_session_selection(&app.workspace.as_ref().unwrap().session, bass);
    frame(&mut app, vec![]);

    // egui-winit swallows the press: with no text to paste, only the release arrives.
    frame(&mut app, vec![v_up(Modifiers::COMMAND)]);
    assert_eq!(slots(&app, 2), named(&[(0., "Old")]));

    // With text it sends the text on the press, and the release must not paste again.
    let undo = |app: &mut Desktop| {
        app.dispatch(Action::Undo, &ctx);
        app.studio
            .set_session_selection(&app.workspace.as_ref().unwrap().session, bass);
    };
    undo(&mut app);
    frame(&mut app, vec![Event::Paste("text".into())]);
    assert_eq!(slots(&app, 2), named(&[(0., "Old")]));
    undo(&mut app);
    frame(&mut app, vec![v_up(Modifiers::COMMAND)]);
    assert!(slots(&app, 2).is_empty());

    // Ctrl may be let go before V. What was pressed in between, or another chord, is no paste.
    let shifted = Modifiers::COMMAND | Modifiers::SHIFT;
    let focused = Event::WindowFocused(true);
    let typed = Event::Ime(ImeEvent::Preedit("v".into()));
    for (chord, between, pasted) in [
        (Modifiers::COMMAND, vec![], true),
        (Modifiers::COMMAND, vec![focused], false),
        (Modifiers::COMMAND, vec![typed], false),
        (shifted, vec![], false),
        (Modifiers::NONE, vec![], false),
    ] {
        frame_with(&mut app, chord, vec![]);
        frame_with(&mut app, Modifiers::NONE, between.clone());
        frame_with(&mut app, Modifiers::NONE, vec![v_up(Modifiers::NONE)]);
        assert_eq!(!slots(&app, 2).is_empty(), pasted, "{chord:?} {between:?}");
        if pasted {
            undo(&mut app);
        }
    }
}
