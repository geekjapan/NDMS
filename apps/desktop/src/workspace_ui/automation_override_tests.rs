// SPDX-License-Identifier: AGPL-3.0-only

use egui::accesskit::{self, NodeId};
use egui::{Event, FullOutput, Pos2, RawInput, Shape};
use ndms_project::ProjectDocument;
use ndms_session::{ProjectSession, TrackId};
use serde_json::json;

use super::*;
use crate::arrangement::add_track::TrackMenu;

struct Harness {
    app: Desktop,
    ctx: Context,
}

impl Harness {
    fn new(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        Self { app, ctx }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn track(&self) -> TrackId {
        self.session().track_id(0).unwrap()
    }

    fn manual_overrides(&mut self) {
        let track = self.track();
        let workspace = self.app.workspace.as_mut().unwrap();
        workspace
            .session
            .apply_manual(
                workspace.session.stamp(),
                &[
                    Command::SetVolume { track, value: 0.8 },
                    Command::SetPan { track, value: -0.2 },
                ],
            )
            .unwrap();
        workspace.refresh();
    }

    fn frame(&mut self, width: f32, events: Vec<Event>) -> (FullOutput, Vec<Action>) {
        let mut actions = Vec::new();
        let output = self.ctx.run(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 500.))),
                ..Default::default()
            },
            |ctx| {
                self.app.transport(ctx, &mut actions);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let ws = self.app.workspace.as_mut().unwrap();
                    let input = ws.arrangement.show(
                        ui,
                        &ws.session,
                        &ws.song,
                        &ws.assets,
                        (0., false),
                        TrackMenu {
                            language: Language::English,
                            recent: &[],
                        },
                        &mixer::CueOutput::Disabled,
                    );
                    assert!(input.commands.is_empty());
                });
                if let Some((stamp, request)) = control_automation::take(ctx) {
                    actions.push(Action::ControlAutomation(stamp, request));
                }
            },
        );
        (output, actions)
    }

    fn dispatch_release(&mut self, actions: Vec<Action>) {
        let mut releases = actions.into_iter().filter(|action| {
            matches!(
                action,
                Action::ReenableAutomation
                    | Action::ControlAutomation(_, control_automation::Request::Resume(..))
            )
        });
        self.app.dispatch(releases.next().unwrap(), &self.ctx);
        assert!(releases.next().is_none());
    }
}

fn document() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":0,"name":"Bass","automation":[
                {"target":0,"points":[{"beat":1,"value":0.4}]},
                {"target":1,"points":[{"beat":1,"value":0.4}]}
            ]}]
        }))
        .unwrap()
}

fn node(output: &FullOutput, label: &str) -> Option<NodeId> {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
}

fn bounds(output: &FullOutput, target: NodeId) -> accesskit::Rect {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(id, _)| *id == target)
        .unwrap()
        .1
        .bounds()
        .unwrap()
}

fn click(target: NodeId) -> Vec<Event> {
    vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
        action: accesskit::Action::Click,
        target,
        data: None,
    })]
}

fn marker(output: &FullOutput, radius: f32, tone: egui::Color32) -> bool {
    output.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Circle(circle) if circle.radius == radius && circle.fill == tone)
    })
}

#[test]
fn automation_override_indicators_and_release_from_arrangement() {
    let mut harness = Harness::new(document());
    harness.manual_overrides();
    let wide = 1100.;
    let before = harness.frame(wide, vec![]).0;
    let lane = node(&before, "Bass automation lane · 2 overridden").unwrap();
    assert!(node(&before, "Bass automation · Volume").is_none());
    assert!(node(&before, "Re-enable automation (2)").is_some());

    let open = harness.frame(wide, click(lane)).0;
    assert!(node(&open, "Bass automation · Volume").is_some());
    let amber = color(AMBER);
    // ArrangementView.AutoEditor.cs:466
    let line = crate::theme::role("VizInk");
    assert!(marker(&open, 3., line.gamma_multiply(0.4)));
    assert!(!marker(&open, 3., line));
    assert!(before.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Text(text) if text.galley.job.text == "A" && text.fallback_color == amber)
    }));

    let popup = harness
        .frame(
            wide,
            click(node(&open, "Bass automation destination").unwrap()),
        )
        .0;
    let release = node(&popup, "Re-enable automation").unwrap();
    let (_, actions) = harness.frame(wide, click(release));
    harness.dispatch_release(actions);

    let resumed = harness.frame(wide, vec![]).0;
    assert_eq!(
        harness
            .session()
            .overridden_automation(Some(harness.track()))
            .collect::<Vec<_>>(),
        [1]
    );
    assert!(marker(&resumed, 3., line));
    assert!(node(&resumed, "Bass automation lane · 1 overridden").is_some());

    let compact = 650.;
    let compact_frame = harness.frame(compact, vec![]).0;
    let release_all = node(&compact_frame, "Re-enable automation (1)").unwrap();
    let bounds = bounds(&compact_frame, release_all);
    assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(compact));
    let at = pos2(
        (bounds.x0 + bounds.x1) as f32 / 2.,
        (bounds.y0 + bounds.y1) as f32 / 2.,
    );
    let pointer = |pressed| Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    harness.frame(compact, vec![Event::PointerMoved(at), pointer(true)]);
    let (_, actions) = harness.frame(compact, vec![pointer(false)]);
    harness.dispatch_release(actions);
    let final_frame = harness.frame(compact, vec![]).0;
    assert!(!harness.session().has_automation_overrides());
    assert!(node(&final_frame, "Re-enable automation (1)").is_none());
    assert!(node(&final_frame, "Bass automation lane").is_some());
    assert_eq!(
        harness.session().document().manifest()["tracks"][0]["automation"],
        document().manifest()["tracks"][0]["automation"],
    );
}

#[test]
fn f1952_transport_overflow_reenables_automation_when_its_toggle_is_shed() {
    let mut harness = Harness::new(document());
    harness.manual_overrides();
    let narrow = 470.0;
    let bar = harness.frame(narrow, vec![]).0;
    assert!(node(&bar, "Automation").is_none());
    assert!(node(&bar, "Re-enable automation (2)").is_some());
    harness.frame(
        narrow,
        click(node(&bar, "More transport controls").unwrap()),
    );
    let menu = harness.frame(narrow, vec![]).0;
    let automation = bounds(&menu, node(&menu, "Automation").unwrap());
    let release = node(&menu, "Re-enable automation").unwrap();
    assert!(bounds(&menu, release).y0 >= automation.y1);
    let (_, actions) = harness.frame(narrow, click(release));
    harness.dispatch_release(actions);
    assert!(!harness.session().has_automation_overrides());
    assert!(!egui::Popup::is_any_open(&harness.ctx));
}

#[test]
fn automation_override_release_rejects_stale_lane_and_resets_on_replacement() {
    let mut harness = Harness::new(document());
    harness.manual_overrides();
    let wide = 1100.;
    let first = harness.frame(wide, vec![]).0;
    let open = harness
        .frame(
            wide,
            click(node(&first, "Bass automation lane · 2 overridden").unwrap()),
        )
        .0;
    let popup = harness
        .frame(
            wide,
            click(node(&open, "Bass automation destination").unwrap()),
        )
        .0;
    let (_, stale) = harness.frame(wide, click(node(&popup, "Re-enable automation").unwrap()));

    let track = harness.track();
    let ws = harness.app.workspace.as_mut().unwrap();
    ws.session
        .apply(
            ws.session.stamp(),
            &[Command::RemoveAutomationLane {
                track: Some(track),
                index: 0,
            }],
        )
        .unwrap();
    ws.refresh();
    let stamp = harness.session().stamp();
    let stale_request = stale
        .iter()
        .find_map(|action| match action {
            Action::ControlAutomation(stamp, request @ control_automation::Request::Resume(..)) => {
                Some(Action::ControlAutomation(*stamp, request.clone()))
            }
            _ => None,
        })
        .unwrap();
    harness.dispatch_release(stale);
    assert_eq!(harness.session().stamp(), stamp);
    assert_eq!(
        harness
            .session()
            .overridden_automation(Some(track))
            .collect::<Vec<_>>(),
        [0],
        "the pan lane now occupies the old volume lane index"
    );

    harness.app.replace(document(), &harness.ctx);
    let reset = harness.frame(wide, vec![]).0;
    assert!(node(&reset, "Bass automation lane").is_some());
    assert!(node(&reset, "Re-enable automation (1)").is_none());
    assert!(!harness.session().has_automation_overrides());
    harness.manual_overrides();
    harness.dispatch_release(vec![stale_request]);
    assert_eq!(harness.session().automation_override_count(), 2);
}

#[test]
fn automation_override_master_tempo_picker_resumes_only_tempo() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120.0},
            "master":{"automation":[
                {"target":6,"points":[{"beat":0,"value":90.0}]},
                {"target":1,"points":[{"beat":0,"value":0.4}]}
            ]}
        }))
        .unwrap();
    let mut harness = Harness::new(document);
    let workspace = harness.app.workspace.as_mut().unwrap();
    workspace
        .session
        .apply_manual(
            workspace.session.stamp(),
            &[
                Command::SetTempo { bpm: 140.0 },
                Command::SetMasterPan { pan: 0.1 },
            ],
        )
        .unwrap();
    workspace.refresh();
    assert_eq!(harness.session().manual_tempo_bpm(), Some(140.0));
    let wide = 1100.;
    let before = harness.frame(wide, vec![]).0;
    assert!(node(&before, "Master automation lane · 2 overridden").is_some());
    assert!(marker(&before, 3.5, color(AMBER).gamma_multiply(0.4)));
    assert!(!marker(&before, 3.5, color(AMBER)));
    let popup = harness
        .frame(
            wide,
            click(node(&before, "Master automation destination").unwrap()),
        )
        .0;
    let release = node(&popup, "Re-enable automation").unwrap();
    let (_, actions) = harness.frame(wide, click(release));
    harness.dispatch_release(actions);
    let resumed = harness.frame(wide, vec![]).0;
    assert!(marker(&resumed, 3.5, color(AMBER)));
    assert!(!marker(&resumed, 3.5, color(AMBER).gamma_multiply(0.4)));
    assert!(harness.session().tempo_automated());
    assert_eq!(
        harness.session().playback_tempo().unwrap().bpm_at(0.0),
        90.0
    );
    assert_eq!(
        harness
            .session()
            .overridden_automation(None)
            .collect::<Vec<_>>(),
        [1]
    );
}

#[test]
fn automation_override_group_picker_resumes_one_lane_beside_link_control() {
    let document = document();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["type"] = json!(3);
    manifest["tracks"][0]["name"] = json!("Bus");
    manifest["tracks"][0]["editLink"] = json!(true);
    let mut harness = Harness::new(document.with_manifest(manifest).unwrap());
    harness.manual_overrides();
    let wide = 1100.;
    let closed = harness.frame(wide, vec![]).0;
    let lane = node(&closed, "Bus automation lane · 2 overridden").unwrap();
    let open = harness.frame(wide, click(lane)).0;
    assert!(node(&open, "Bus automation · Volume").is_some());
    let picker = node(&open, "Bus automation destination").unwrap();
    let link = node(&open, "Arrangement link tracks in Bus").unwrap();
    let picker_bounds = bounds(&open, picker);
    let link_bounds = bounds(&open, link);
    assert!(
        // It is on the lane, right of the header (ArrangementView.AutoEditor.cs:96).
        picker_bounds.x0 >= link_bounds.x1,
        "picker {picker_bounds:?} overlaps Link {link_bounds:?}"
    );

    let popup = harness.frame(wide, click(picker)).0;
    let release = node(&popup, "Re-enable automation").unwrap();
    let (_, actions) = harness.frame(wide, click(release));
    harness.dispatch_release(actions);
    assert_eq!(
        harness
            .session()
            .overridden_automation(Some(harness.track()))
            .collect::<Vec<_>>(),
        [1]
    );
    assert_eq!(
        harness.session().document().manifest()["tracks"][0]["editLink"],
        true
    );
}
