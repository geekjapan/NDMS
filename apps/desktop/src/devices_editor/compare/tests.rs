// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, epaint::ClippedShape};
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::TrackId;
use serde_json::json;

use super::*;
use crate::devices_editor::{
    DeviceEditor, DeviceEditorEdit,
    tests::{frame_with_events, test_context, text_position},
};

struct Inspector {
    ctx: Context,
    editor: DeviceEditor,
}

impl Inspector {
    fn new() -> Self {
        Self {
            ctx: test_context(),
            editor: DeviceEditor::default(),
        }
    }

    fn draw(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        events: Vec<Event>,
    ) -> Vec<ClippedShape> {
        let (shapes, commands) =
            frame_with_events(&self.ctx, &mut self.editor, session, track, events);
        assert!(commands.is_empty());
        shapes
    }

    fn close_menu(&mut self, session: &ProjectSession, track: TrackId) {
        self.draw(
            session,
            track,
            click(Pos2::new(10.0, 10.0), PointerButton::Primary),
        );
    }

    fn open_compare(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        title: &str,
    ) -> Vec<ClippedShape> {
        self.close_menu(session, track);
        let shapes = self.draw(session, track, Vec::new());
        let header = text_position(&shapes, "Utility");
        self.draw(session, track, click(header, PointerButton::Secondary));
        let shapes = self.draw(session, track, Vec::new());
        let compare = text_position(&shapes, title);
        self.draw(session, track, vec![Event::PointerMoved(compare)]);
        self.draw(session, track, Vec::new())
    }

    fn select(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        title: &str,
        item: &str,
    ) -> Option<DeviceEditorEdit> {
        let shapes = self.open_compare(session, track, title);
        self.draw(
            session,
            track,
            click(text_position(&shapes, item), PointerButton::Primary),
        );
        self.editor.take_compare_edit()
    }

    fn switch(&mut self, session: &mut ProjectSession, track: TrackId, title: &str, side: &str) {
        let edit = self
            .select(session, track, title, side)
            .expect("switch action");
        edit.apply(session).unwrap();
        self.editor.finish_edit(edit);
    }
}

fn click(pos: Pos2, button: PointerButton) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::PointerButton {
            pos,
            button,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]
}

const RATE: u32 = 48_000;

fn fixture() -> (tempfile::TempDir, ProjectSession) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("compare.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    Audio {
        sample_rate: RATE,
        frames: vec![[0.25, -0.125]; 512],
    }
    .write_wav(&root.join("samples/synthetic.wav"))
    .unwrap();
    let manifest = json!({
        "formatVersion":39,
        "tracks":[
            {
                "name":"Compare source",
                "devices":[{"builtinKind":4}],
                "audioClips":[{"sample":"samples/synthetic.wav","startBeat":0}]
            },
            {"name":"Same kind, different track","devices":[{"builtinKind":4}]}
        ]
    });
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    (
        temp,
        ProjectSession::new(ProjectDocument::open(&root).unwrap()),
    )
}

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    session.apply_manual(session.stamp(), commands).unwrap();
}

fn param(device: DeviceId, index: usize, value: f64) -> Command {
    Command::SetDeviceParameter {
        device,
        index,
        value,
    }
}

fn render(session: &ProjectSession) -> Vec<[f32; 2]> {
    Renderer::prepare(session.document(), RATE)
        .unwrap()
        .render(512, 128)
        .unwrap()
        .frames
}

#[test]
fn headless_compare_preserves_sound_and_switches_in_one_undo() {
    let (_temp, mut session) = fixture();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut inspector = Inspector::new();
    let a = render(&session);
    assert!(a[256][0] > 0.1);
    let shapes = inspector.draw(&session, track, Vec::new());
    inspector.draw(
        &session,
        track,
        click(text_position(&shapes, "Utility"), PointerButton::Primary),
    );

    inspector.switch(&mut session, track, "Compare: A", "B");
    assert!(!session.can_undo());
    assert!(!session.is_dirty());
    assert_eq!(render(&session), a);
    let copy = inspector.select(&session, track, "Compare: B", "Copy B to A");
    assert!(copy.is_none());

    apply(
        &mut session,
        &[
            param(device, 0, -12.0),
            param(device, 1, 0.5),
            param(device, 17, 1.0),
        ],
    );
    let b = render(&session);
    assert!(b[256][0] > 0.0 && b[256][0] < a[256][0] * 0.25);
    assert!(b[256][1].abs() < a[256][1].abs() * 0.3);

    inspector.switch(&mut session, track, "Compare: B", "A");
    let params = &session.document().manifest()["tracks"][0]["devices"][0]["params"];
    assert_eq!(
        (params[0].as_f64(), params[1].as_f64(), params[17].as_f64()),
        (Some(0.0), Some(0.0), Some(1.0))
    );
    assert_eq!(render(&session), a);
    let edit = inspector
        .select(&session, track, "Compare: A", "B")
        .unwrap();
    edit.apply(&mut session).unwrap();
    inspector.editor.finish_edit(edit);
    assert_eq!(render(&session), b);

    session.undo(session.stamp()).unwrap();
    assert_eq!(render(&session), a);
    session.redo(session.stamp()).unwrap();
    assert_eq!(render(&session), b);
    assert!(
        inspector
            .select(&session, track, "Compare: B", "Copy B to A")
            .is_none()
    );
    let copied_at = session.stamp();
    inspector.switch(&mut session, track, "Compare: B", "A");
    assert_eq!(session.stamp(), copied_at);
    assert_eq!(render(&session), b);

    let stale = inspector
        .select(&session, track, "Compare: A", "B")
        .unwrap();
    apply(&mut session, &[param(device, 0, -6.0)]);
    assert!(matches!(
        stale.apply(&mut session),
        Err(SessionError::Stale { .. })
    ));
    inspector.open_compare(&session, track, "Compare: A");
    eprintln!("Utility frame 256, A={:?}, B={:?}", a[256], b[256]);
}

#[test]
fn compare_lifetime_tracks_identity_and_forgets_deleted_banks() {
    let (_temp, mut session) = fixture();
    let track = session.track_id(0).unwrap();
    let other_track = session.track_id(1).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut inspector = Inspector::new();
    inspector.switch(&mut session, track, "Compare: A", "B");
    apply(&mut session, &[param(device, 0, -12.0)]);
    inspector.open_compare(&session, other_track, "Compare: A");
    inspector.open_compare(&session, track, "Compare: B");

    apply(
        &mut session,
        &[Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 1,
            index: 1,
        }],
    );
    apply(&mut session, &[Command::MoveDevice { device, index: 1 }]);
    inspector.editor.prune_compare(&session);
    assert_eq!(session.device_id(track, DeviceKind::Audio, 1), Some(device));
    inspector.open_compare(&session, track, "Compare: B");
    session.undo(session.stamp()).unwrap();
    inspector.editor.prune_compare(&session);
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), Some(device));
    inspector.open_compare(&session, track, "Compare: B");

    apply(&mut session, &[Command::RemoveDevice { device }]);
    inspector.editor.prune_compare(&session);
    session.undo(session.stamp()).unwrap();
    inspector.editor.prune_compare(&session);
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), Some(device));
    inspector.switch(&mut session, track, "Compare: A", "B");
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0]["params"][0].as_f64(),
        Some(-12.0)
    );
    inspector.editor.clear_compare();
    let (_replacement_temp, replacement) = fixture();
    inspector.open_compare(&replacement, replacement.track_id(0).unwrap(), "Compare: A");
}

#[test]
fn group_keeps_the_inactive_bank_for_ungroup_and_undo() {
    let (_temp, mut session) = fixture();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut ui = Inspector::new();
    ui.switch(&mut session, track, "Compare: A", "B");
    apply(&mut session, &[param(device, 0, -12.0)]);
    let menu = |ui: &mut Inspector, session: &mut ProjectSession, header: &str, action: &str| {
        ui.close_menu(session, track);
        let shapes = ui.draw(session, track, vec![]);
        ui.draw(
            session,
            track,
            click(text_position(&shapes, header), PointerButton::Secondary),
        );
        let shapes = ui.draw(session, track, vec![]);
        let (_, commands) = frame_with_events(
            &ui.ctx,
            &mut ui.editor,
            session,
            track,
            click(text_position(&shapes, action), PointerButton::Primary),
        );
        assert_eq!(commands.len(), 1);
        apply(session, &commands);
        ui.editor.prune_compare(session);
    };
    menu(&mut ui, &mut session, "Utility", "Group into rack");
    // The Utility is no longer in its original slot after this edit.
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    apply(
        &mut session,
        &[
            Command::EditRack {
                rack,
                edit: ndms_session::RackEdit::AddChild {
                    chain: 0,
                    kind: DeviceKind::Audio,
                    builtin_kind: 3,
                },
            },
            Command::MoveRackChild {
                rack,
                chain: 0,
                kind: DeviceKind::Audio,
                slot: 1,
                index: 0,
            },
        ],
    );
    ui.editor.prune_compare(&session);
    menu(&mut ui, &mut session, "Audio Effect Rack", "Ungroup rack");
    let utility = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][1]["builtinKind"],
        4
    );
    // Bring the restored Utility into the small test viewport.
    apply(
        &mut session,
        &[Command::MoveDevice {
            device: utility,
            index: 0,
        }],
    );
    ui.editor.prune_compare(&session);
    // Ungroup selects both cards. Compare belongs to a single card's menu.
    let shapes = ui.draw(&session, track, vec![]);
    ui.draw(
        &session,
        track,
        click(text_position(&shapes, "Utility"), PointerButton::Primary),
    );
    ui.switch(&mut session, track, "Compare: B", "A");
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0]["params"][0],
        0.0
    );
    for _ in 0..5 {
        session.undo(session.stamp()).unwrap();
        ui.editor.prune_compare(&session);
    }
    ui.open_compare(&session, track, "Compare: B");
}
