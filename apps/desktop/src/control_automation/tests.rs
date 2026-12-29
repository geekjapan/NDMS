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
        let mut cards = Self { ctx, app, time: 0. };
        let track = cards.session().track_id(0).unwrap();
        let ctx = cards.ctx.clone();
        let device = cards.session().device_order().next();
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

            // A second press has no curve left to catch.
            let stamp = cards.session().stamp();
            cards.press_and_leave(at, false);
            assert_eq!(cards.session().stamp(), stamp, "{case}");

            let ctx = cards.ctx.clone();
            cards.app.dispatch(Action::Undo, &ctx);
            assert_eq!(cards.session().document().manifest(), &original, "{case}");
            cards.app.dispatch(Action::Redo, &ctx);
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
