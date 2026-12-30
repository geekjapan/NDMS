// SPDX-License-Identifier: AGPL-3.0-only

use std::process;
use std::thread;
use std::time::{Duration, Instant};

use egui::accesskit::{Action, ActionRequest, Node, NodeId, Role};

use super::*;

const SOURCE: &[u8] = br#"
tool({can: 'change', run({limit = true}) {
    nota.set_tempo({bpm: 180});
    if (limit) {
        while (true) { /a+/.test('synthetic'); }
    }
    return 42;
}});
"#;

fn frame(
    panel: &mut ScriptPanel,
    session: &mut ProjectSession,
    ctx: &Context,
    click: Option<NodeId>,
) -> Vec<(NodeId, Node)> {
    let mut action = None;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 800.0),
            )),
            events: click
                .map(|target| {
                    egui::Event::AccessKitActionRequest(ActionRequest {
                        action: Action::Click,
                        target,
                        data: None,
                    })
                })
                .into_iter()
                .collect(),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = panel.show(ui, session, false, None, &Default::default(), None);
            });
        },
    );
    if let Some(action) = action {
        panel.dispatch(action, session, ctx, ScriptTransport::default());
    }
    panel.poll(session, ctx);
    output.platform_output.accesskit_update.unwrap().nodes
}

fn button(nodes: &[(NodeId, Node)], label: &str) -> NodeId {
    let (id, node) = nodes
        .iter()
        .find(|(_, node)| node.role() == Role::Button && node.label() == Some(label))
        .unwrap_or_else(|| panic!("missing {label} button"));
    assert!(!node.is_disabled(), "{label} is disabled");
    *id
}

fn wait_for_run_button(
    panel: &mut ScriptPanel,
    session: &mut ProjectSession,
    ctx: &Context,
    start: Instant,
) -> Duration {
    let deadline = start + Duration::from_secs(3);
    loop {
        let nodes = frame(panel, session, ctx, None);
        if nodes.iter().any(|(_, node)| {
            node.role() == Role::Button && node.label() == Some("Run script") && !node.is_disabled()
        }) {
            return start.elapsed();
        }
        assert!(
            Instant::now() < deadline,
            "Run script did not become available"
        );
        thread::sleep(Duration::from_millis(16));
    }
}

fn workers() -> Vec<u32> {
    let parent = process::id().to_string();
    let result = process::Command::new("/usr/bin/pgrep")
        .args(["-P", &parent, "-f", "/ndms-script-host$"])
        .output()
        .unwrap();
    match result.status.code() {
        Some(0) => std::str::from_utf8(&result.stdout)
            .unwrap()
            .lines()
            .map(|pid| pid.parse().unwrap())
            .collect(),
        Some(1) => vec![],
        _ => panic!("pgrep failed: {}", result.status),
    }
}

fn tempo(session: &ProjectSession) -> f64 {
    session.document().manifest()["transport"]["bpm"]
        .as_f64()
        .unwrap_or(120.0)
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn script_cancel_click_reaps_worker_and_preserves_history() {
    // The other tests of this process start workers of the same name. Run in a process that has
    // only this test's worker.
    const ALONE: &str = "NDMS_SCRIPT_CANCEL_TEST_ALONE";
    if std::env::var_os(ALONE).is_none() {
        let (_, module) = module_path!().split_once("::").unwrap();
        let test = format!("{module}::script_cancel_click_reaps_worker_and_preserves_history");
        let status = process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", &test, "--nocapture"])
            .env(ALONE, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let (_directory, _, mut session) = fixture(SOURCE);
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    theme::install(&ctx);
    ctx.enable_accesskit();

    let nodes = frame(&mut panel, &mut session, &ctx, None);
    frame(
        &mut panel,
        &mut session,
        &ctx,
        Some(button(&nodes, "Review Synthetic")),
    );
    let nodes = frame(&mut panel, &mut session, &ctx, None);
    frame(
        &mut panel,
        &mut session,
        &ctx,
        Some(button(&nodes, "Approve these bytes")),
    );
    wait_for_approval(&mut panel, &mut session, &ctx);
    assert!(panel.review.as_ref().unwrap().approval.is_some());
    assert!(workers().is_empty());

    for history in [false, true] {
        if history {
            // Fill the 128-entry history, then expose both halves by undoing 32 entries.
            for entry in 1..=128 {
                session
                    .apply(
                        session.stamp(),
                        &[Command::SetTempo {
                            bpm: 120.0 + f64::from(entry) / 2.0,
                        }],
                    )
                    .unwrap();
            }
            session.mark_saved();
            for _ in 0..32 {
                session.undo(session.stamp()).unwrap();
            }
        }
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        let dirty = session.is_dirty();
        let mut samples = Vec::new();
        for _ in 0..20 {
            let nodes = frame(&mut panel, &mut session, &ctx, None);
            frame(
                &mut panel,
                &mut session,
                &ctx,
                Some(button(&nodes, "Run script")),
            );
            let nodes = frame(&mut panel, &mut session, &ctx, None);
            let cancel = button(&nodes, "Stop script");
            let worker_deadline = Instant::now() + Duration::from_millis(200);
            loop {
                let active = workers();
                if !active.is_empty() {
                    assert_eq!(active.len(), 1);
                    break;
                }
                assert!(
                    Instant::now() < worker_deadline,
                    "worker was never observed"
                );
            }
            let start = Instant::now();
            frame(&mut panel, &mut session, &ctx, Some(cancel));
            let elapsed = wait_for_run_button(&mut panel, &mut session, &ctx, start);
            assert!(workers().is_empty(), "Run enabled before worker exit");
            assert!(matches!(panel.feedback.as_ref(), Some(Err(e)) if e.contains("cancelled")));
            assert_eq!(session.stamp(), stamp);
            assert_eq!(session.document().manifest(), &before);
            assert_eq!(session.is_dirty(), dirty);
            samples.push(elapsed);
            println!(
                "cancel full_history={history} elapsed_ms={:.3}",
                elapsed.as_secs_f64() * 1000.0
            );
        }
        samples.sort_unstable();
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        let max = *samples.last().unwrap();
        println!(
            "cancel full_history={history} n={} p95_ms={:.3} max_ms={:.3}",
            samples.len(),
            p95.as_secs_f64() * 1000.0,
            max.as_secs_f64() * 1000.0
        );
        assert!(max <= Duration::from_millis(500));

        let nodes = frame(&mut panel, &mut session, &ctx, None);
        let start = Instant::now();
        frame(
            &mut panel,
            &mut session,
            &ctx,
            Some(button(&nodes, "Run script")),
        );
        let elapsed = wait_for_run_button(&mut panel, &mut session, &ctx, start);
        assert!(workers().is_empty());
        assert!(matches!(panel.feedback.as_ref(), Some(Err(e)) if e.contains("limit")));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        println!(
            "work_limit full_history={history} elapsed_ms={:.3}",
            elapsed.as_secs_f64() * 1000.0
        );
    }

    for entry in (0..96).rev() {
        session.undo(session.stamp()).unwrap();
        assert_eq!(tempo(&session), 120.0 + f64::from(entry) / 2.0);
    }
    assert!(!session.can_undo());
    for entry in 1..=128 {
        session.redo(session.stamp()).unwrap();
        assert_eq!(tempo(&session), 120.0 + f64::from(entry) / 2.0);
    }
    assert!(!session.can_redo());
    assert!(!session.is_dirty());

    panel.review.as_mut().unwrap().arguments = r#"{"limit":false}"#.into();
    let nodes = frame(&mut panel, &mut session, &ctx, None);
    frame(
        &mut panel,
        &mut session,
        &ctx,
        Some(button(&nodes, "Run script")),
    );
    wait_for_run_button(&mut panel, &mut session, &ctx, Instant::now());
    assert!(matches!(panel.feedback.as_ref(), Some(Ok(completion))
        if matches!(completion.effect, CompletionEffect::ProjectEdit) && completion.outcome.result == 42));
    assert_eq!(tempo(&session), 180.0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(tempo(&session), 184.0);
    assert!(!session.is_dirty());
}
