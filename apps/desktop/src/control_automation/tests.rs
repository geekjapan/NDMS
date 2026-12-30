// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2,
};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;
use crate::{Action, Desktop, Workspace};

struct Cards {
    ctx: Context,
    app: Desktop,
    time: f64,
    touches: Vec<ndms_engine::EffectTouch>,
}

impl Cards {
    fn new(track: Value) -> Self {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([track]);
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(
            document.with_manifest(manifest).unwrap(),
            &ctx,
            false,
        ));
        let mut cards = Self {
            ctx,
            app,
            time: 0.,
            touches: Vec::new(),
        };
        let track = cards.session().track_id(0).unwrap();
        let ctx = cards.ctx.clone();
        let session = cards.session();
        let device = session
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .or_else(|| session.device_order().next());
        let generation = cards.session().stamp().generation;
        cards
            .app
            .dispatch(Action::OpenMixerDevices(generation, track, device), &ctx);
        for _ in 0..80 {
            let shown = cards.automated();
            if shown.iter().all(|at| at.y < 1000.) {
                break;
            }
            cards.frame(vec![
                Event::PointerMoved(pos2(300., 1000.)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -30.),
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        cards.frame(vec![Event::PointerMoved(Pos2::ZERO)]);
        cards.time += 1.;
        cards.app.playback.beat = 2.;
        cards.frame(vec![]);
        cards
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.time += 0.02;
        let mut actions = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440., 1200.))),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| {
                actions.clear();
                self.app.shortcuts(ctx, &mut actions);
                self.app.draw(ctx, &mut actions);
                self.app.record_parameter_drags(ctx);
            },
        );
        let ctx = self.ctx.clone();
        for action in actions {
            self.app.dispatch(action, &ctx);
        }
        self.app.finish_parameter_pointer(&ctx);
        self.touches = self.app.effect_touches(&ctx, self.session());
        output
    }

    /// Every control that shows the automated lane, from top to bottom.
    fn automated(&mut self) -> Vec<Pos2> {
        let output = self.frame(vec![]);
        let update = output.platform_output.accesskit_update.as_ref().unwrap();
        let mut found: Vec<_> = update
            .nodes
            .iter()
            .filter(|(_, node)| node.description() == Some("Automated"))
            .map(|(_, node)| {
                let bounds = node.bounds().unwrap();
                pos2(
                    (bounds.x0 + bounds.x1) as f32 * 0.5,
                    (bounds.y0 + bounds.y1) as f32 * 0.5,
                )
            })
            .collect();
        found.sort_by(|a, b| a.y.total_cmp(&b.y));
        found
    }

    fn button(&mut self, pos: Pos2, pressed: bool) {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
}

fn ramp(target: i64, device: i64, parameter: i64, [from, to]: [f64; 2]) -> Value {
    json!({"target":target,"deviceIndex":device,"paramIndex":parameter,"points":[
        {"beat":0,"value":from},{"beat":4,"value":to}]})
}

/// (card, track, where the parameter is saved, value of the curve at the press)
fn automated_cards() -> [(&'static str, Value, &'static str, f64); 4] {
    let audio = |kind: u32, lane| json!({"type":0,"name":"Audio","devices":[{"builtinKind":kind}],"automation":[lane]});
    let mut morph = ramp(3, -1, -1, [0.2, 0.8]);
    morph["slot"] = json!(-1);
    morph["pluginParamId"] = json!("lo.morph");
    [
        (
            "Utility gain",
            audio(4, ramp(2, 0, 0, [-6., 12.])),
            "/devices/0/params/0",
            3.,
        ),
        (
            "Compressor threshold",
            audio(1, ramp(2, 0, 0, [-40., -20.])),
            "/devices/0/params/0",
            -30.,
        ),
        (
            "Velocity",
            json!({"type":1,"name":"Keys","midiEffects":[{"kind":4}],
                "automation":[ramp(4, 0, 5, [0.2, 0.8])]}),
            "/midiEffects/0/params/5",
            0.5,
        ),
        (
            "Twin morph",
            json!({"type":1,"name":"Keys","instrument":{"kind":18},"automation":[morph]}),
            "",
            0.5,
        ),
    ]
}

impl Cards {
    fn heard(&self, saved: &str) -> Option<f64> {
        if saved.is_empty() {
            let index = ndms_instruments::twin_authoring::twin_parameter_index("lo.morph").unwrap();
            let track = self.session().track_id(0).unwrap();
            return Some(self.session().twin_parameters(track).unwrap()[index].into());
        }
        self.session().document().manifest()["tracks"][0]
            .pointer(saved)
            .and_then(Value::as_f64)
    }

    /// Press without moving while the curve runs on, then leave a number the click opened.
    fn press_and_leave(&mut self, at: Pos2, escape: bool) {
        self.time += 1.;
        self.app.playback.beat = 2.;
        self.button(at, true);
        self.app.playback.beat = 4.;
        self.frame(vec![]);
        if escape {
            self.key(Key::Escape);
        }
        self.button(at, false);
        self.time += 1.;
        self.button(pos2(1300., 8.), true);
        self.button(pos2(1300., 8.), false);
    }

    fn key(&mut self, key: Key) {
        self.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
    }
}

#[test]
fn f1028_pressing_an_automated_card_control_keeps_the_value_it_caught() {
    for (card, track, saved, value) in automated_cards() {
        let count = Cards::new(track.clone()).automated().len();
        assert_eq!(
            count,
            if card.starts_with("Comp") { 2 } else { 1 },
            "{card}"
        );
        for control in 0..count {
            let case = format!("{card}, control {control}");
            let mut cards = Cards::new(track.clone());
            let original = cards.session().document().manifest().clone();
            let at = cards.automated()[control];

            cards.press_and_leave(at, true);
            assert!(!cards.session().has_automation_overrides(), "{case}");
            assert_eq!(cards.session().document().manifest(), &original, "{case}");

            cards.press_and_leave(at, false);
            assert!(cards.session().has_automation_overrides(), "{case}");
            let heard = cards.heard(saved).unwrap();
            assert!((heard - value).abs() < 1e-6, "{case}: {heard}");
            let taken = cards.session().document().manifest().clone();
            assert_eq!(
                taken["tracks"][0]["automation"], original["tracks"][0]["automation"],
                "{case}"
            );

            // A second press has no curve left to catch, and an unmoved press adds no undo step
            // (Nota EngineHistory.cpp:424-439, EngineAutomation.cpp:108-152).
            let stamp = cards.session().stamp();
            assert!(!cards.session().can_undo(), "{case}");
            cards.press_and_leave(at, false);
            assert_eq!(cards.session().stamp(), stamp, "{case}");
            assert!(!cards.session().can_undo(), "{case}");
            assert_eq!(cards.session().document().manifest(), &taken, "{case}");
        }
    }
}

#[test]
fn f1028_a_press_leaves_typing_resets_and_recording_to_the_card() {
    let (_, track, saved, _) = automated_cards()[1].clone();
    let default = f64::from(ndms_effects::builtin_parameters(1).unwrap()[0].default);

    // Typing starts from a click, and its value wins over the curve's.
    let mut cards = Cards::new(track.clone());
    let field = cards.automated()[1];
    cards.time += 1.;
    cards.button(field, true);
    cards.button(field, false);
    assert!(!cards.session().has_automation_overrides());
    cards.frame(vec![Event::Text("-12".into())]);
    cards.key(Key::Enter);
    cards.frame(vec![]);
    assert!(cards.session().has_automation_overrides());
    assert_eq!(cards.heard(saved), Some(-12.));

    // A double-click still resets.
    let mut cards = Cards::new(track.clone());
    let knob = cards.automated()[0];
    cards.time += 1.;
    for _ in 0..2 {
        cards.button(knob, true);
        cards.button(knob, false);
    }
    cards.frame(vec![]);
    assert!(cards.session().has_automation_overrides());
    assert_eq!(cards.heard(saved), Some(default));

    // An armed pass writes the lane, so the press takes nothing over.
    let mut cards = Cards::new(track);
    let knob = cards.automated()[0];
    let ctx = cards.ctx.clone();
    cards.app.dispatch(Action::ToggleTempoRecording, &ctx);
    cards.time += 1.;
    for pressed in [true, false] {
        cards.app.playback.playing = true;
        cards.button(knob, pressed);
        assert!(cards.app.parameter_write_available());
    }
    assert!(!cards.session().has_automation_overrides());
}

/// Nota stops reading the lane at the press, so the sound stays where it was caught
/// (EffectCardEditing.cs:42-46, RackCard.Macros.cs:78-88, EngineAutomationWrite.cpp:174-200).
#[test]
fn f1028_a_pressed_effect_control_sounds_at_the_value_it_caught() {
    use ndms_engine::Renderer;
    let song = |kind: u32, saved: Value, automation: Value| {
        let mut device = json!({"builtinKind":kind});
        device
            .as_object_mut()
            .unwrap()
            .extend(saved.as_object().unwrap().clone());
        json!({"type":1,"name":"Keys","instrument":{"kind":0},"devices":[device],
            "automation":automation,"midiClips":[{"startBeat":0,"lengthBeats":8,"notes":[
                {"pitch":60,"start":0,"length":8,"velocity":0.8}]}]})
    };
    let hear = |cards: &Cards| {
        let document = cards.session().playback_document().unwrap();
        let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
        for &(target, parameter, value) in &cards.touches {
            let index = renderer
                .effect_parameter_previews()
                .position(|(id, index, range)| {
                    (id, index) == (target, parameter) && range.contains(&value)
                })
                .unwrap();
            renderer.set_effect_parameter_preview(index, Some(value));
        }
        renderer.render(96_000, 512).unwrap().frames
    };
    // The gain is a number and the threshold starts with a graph.
    for (kind, saved, [from, to], value) in [(4, 0., [-6., 12.], 3.), (1, -18., [-40., -20.], -30.)]
    {
        let params = |value: f64| json!({"params":[value]});
        let mut cards = Cards::new(song(
            kind,
            params(saved),
            json!([ramp(2, 0, 0, [from, to])]),
        ));
        let at = cards.automated()[0];
        let moving = hear(&cards);
        let caught = hear(&Cards::new(song(kind, params(value), json!([]))));
        assert!(moving != caught, "{kind}");

        cards.time += 1.;
        cards.button(at, true);
        cards.app.playback.beat = 4.;
        // A long press is no drag either.
        for _ in 0..2 {
            cards.time += 1.;
            cards.frame(vec![]);
            assert!(hear(&cards) == caught, "{kind}");
        }
        assert!(!cards.session().can_undo());

        // Escape gives the sound back to the curve.
        cards.key(Key::Escape);
        assert!(hear(&cards) == moving, "{kind}");
        cards.button(at, false);
        assert!(hear(&cards) == moving, "{kind}");

        cards.press_and_leave(at, false);
        assert!(cards.touches.is_empty());
        assert!(hear(&cards) == caught, "{kind}");
    }
}

/// A knob keeps what the pointer set, even where the saved value was.
#[test]
fn f1028_a_drag_back_to_the_saved_value_leaves_that_value() {
    for (card, track, saved, caught) in automated_cards() {
        let mut cards = Cards::new(track);
        let default = match card {
            "Velocity" => ndms_midi_effects::MidiEffectKind::Velocity
                .param(5)
                .unwrap()
                .default
                .into(),
            "Compressor threshold" => ndms_effects::builtin_parameters(1).unwrap()[0]
                .default
                .into(),
            _ => 0.,
        };
        let value = |cards: &Cards| cards.heard(saved).unwrap_or(default);
        let before = value(&cards);
        // The first control of the threshold is a graph, which jumps to the pointer.
        let at = cards.automated()[usize::from(card.starts_with("Comp"))];
        cards.time += 1.;
        cards.button(at, true);
        cards.frame(vec![Event::PointerMoved(at + vec2(0., -30.))]);
        cards.frame(vec![Event::PointerMoved(at + vec2(0., -30.))]);
        // Instrument controls follow their lane at the playhead (DeviceChainView.cs:340-345,
        // TwinInstrumentCard.cs:195), so Twin morph starts at `caught` (0.5) and must be dragged
        // down to 0.0 to reach its saved value `before`.
        let back = if card == "Twin morph" {
            at + vec2(0., 200.)
        } else {
            at
        };
        cards.frame(vec![Event::PointerMoved(back)]);
        cards.button(back, false);
        assert!(cards.session().has_automation_overrides(), "{card}");
        assert!(before != caught, "{card}");
        assert_eq!(value(&cards), before, "{card}");
    }
}

/// While Record is engaged, a press writes the value it holds from the press to the release, on a
/// new lane if there is none (EngineAutomationWrite.cpp:201-250, 283-312).
#[test]
fn f1028_an_unmoved_press_records_the_value_it_holds() {
    let hold = |cards: &mut Cards, at: Pos2, escape: bool| {
        let ctx = cards.ctx.clone();
        cards.app.dispatch(Action::ToggleTempoRecording, &ctx);
        cards.time += 1.;
        let mut step = |beat: f64, act: &dyn Fn(&mut Cards)| {
            cards.app.playback.playing = true;
            cards.app.playback.beat = beat;
            act(cards);
        };
        step(2., &|cards| cards.button(at, true));
        step(2.5, &|cards| {
            cards.frame(vec![]);
        });
        if escape {
            step(2.75, &|cards| cards.key(Key::Escape));
        }
        step(3., &|cards| cards.button(at, false));
    };
    let value = |cards: &Cards, beat: f64| {
        let lane = &cards.session().document().manifest()["tracks"][0]["automation"][0];
        f64::from(ndms_engine::automation_value_at(lane, beat).unwrap())
    };
    for (card, track, saved, caught) in automated_cards() {
        let mut cards = Cards::new(track.clone());
        let at = cards.automated()[0];
        let original = cards.session().document().manifest().clone();
        hold(&mut cards, at, true);
        assert_eq!(cards.session().document().manifest(), &original, "{card}");

        let mut cards = Cards::new(track.clone());
        let (first, last) = (value(&cards, 1.), value(&cards, 4.));
        hold(&mut cards, at, false);
        assert!(!cards.session().has_automation_overrides(), "{card}");
        for (beat, expected) in [
            (1., first),
            (2., caught),
            (2.5, caught),
            (3., caught),
            (4., last),
        ] {
            let heard = value(&cards, beat);
            assert!((heard - expected).abs() < 1e-5, "{card} {beat}: {heard}");
        }
        assert!(
            (cards.heard(saved).unwrap() - caught).abs() < 1e-5,
            "{card}"
        );
        let ctx = cards.ctx.clone();
        cards.app.dispatch(Action::Undo, &ctx);
        assert_eq!(cards.session().document().manifest(), &original, "{card}");
    }

    // A control without a lane gets one that keeps its saved value.
    let mut track = automated_cards()[0].1.clone();
    track["devices"][0]["params"] = json!([4.]);
    let mut cards = Cards::new(track);
    let at = cards.automated()[0];
    let remove = Command::EditBuiltinAutomation {
        track: cards.session().track_id(0),
        expected: AutomationLaneKey(2, 0, 0),
        action: BuiltinAutomationEdit::Remove { index: 0 },
    };
    let (ctx, stamp) = (cards.ctx.clone(), cards.session().stamp());
    cards
        .app
        .dispatch(Action::PanelCommands(stamp, vec![remove]), &ctx);
    assert!(cards.automated().is_empty());
    hold(&mut cards, at, false);
    assert!(!cards.session().has_automation_overrides());
    for beat in [0., 2., 3., 8.] {
        assert!((value(&cards, beat) - 4.).abs() < 1e-5, "{beat}");
    }
}

/// Clicking a number field opens it for typing. An unrelated edit before it closes must not drop
/// the pending manual takeover, while typing a new value still supersedes it.
#[test]
fn f1028_editing_elsewhere_while_a_number_is_open_keeps_its_takeover() {
    let (_, track, saved, caught) = automated_cards()[1].clone();
    let mut cards = Cards::new(track.clone());
    let field = cards.automated()[1];
    cards.time += 1.;
    cards.app.playback.beat = 2.;
    cards.button(field, true);
    cards.button(field, false);
    assert!(!cards.session().has_automation_overrides());
    // An unrelated edit advances the session revision while the number field is still open.
    let ctx = cards.ctx.clone();
    let stamp = cards.session().stamp();
    cards.app.dispatch(
        Action::PanelCommands(stamp, vec![Command::SetTempo { bpm: 132.0 }]),
        &ctx,
    );
    cards.app.playback.beat = 4.;
    cards.time += 1.;
    cards.button(pos2(1300., 8.), true);
    cards.button(pos2(1300., 8.), false);
    assert!(cards.session().has_automation_overrides());
    assert!((cards.heard(saved).unwrap() - caught).abs() < 1e-5);

    // And typing a new value still supersedes the pending caught takeover cleanly.
    let mut cards = Cards::new(track);
    let field = cards.automated()[1];
    cards.time += 1.;
    cards.app.playback.beat = 2.;
    cards.button(field, true);
    cards.button(field, false);
    cards.frame(vec![Event::Text("-12".into())]);
    cards.key(Key::Enter);
    cards.frame(vec![]);
    assert!(cards.session().has_automation_overrides());
    assert_eq!(cards.heard(saved), Some(-12.));
}

/// Pressing an automated Instrument or MIDI effect control auditions its caught value while held
/// (Nota EngineAutomationWrite.cpp:174-200).
#[test]
fn f1028_pressing_an_instrument_or_midi_control_auditions_its_caught_value() {
    use ndms_engine::EffectTarget;
    for (card, track, _, caught) in &automated_cards()[2..] {
        let mut cards = Cards::new(track.clone());
        let at = cards.automated()[0];
        cards.time += 1.;
        cards.app.playback.beat = 2.;
        cards.button(at, true);
        cards.app.playback.beat = 4.;
        cards.frame(vec![]);
        let expected_kind = if *card == "Velocity" {
            EffectTarget::Midi { track: 0, slot: 0 }
        } else {
            EffectTarget::Instrument { track: 0 }
        };
        assert!(
            cards
                .touches
                .iter()
                .any(|&(target, _, value)| target == expected_kind
                    && (f64::from(value) - caught).abs() < 1e-5),
            "{card}: {:?}",
            cards.touches
        );
        cards.key(Key::Escape);
        assert!(cards.touches.is_empty(), "{card}");
        cards.button(at, false);
        assert!(!cards.session().has_automation_overrides(), "{card}");
    }
}
