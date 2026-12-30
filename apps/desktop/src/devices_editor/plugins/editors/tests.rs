// SPDX-License-Identifier: AGPL-3.0-only

use std::task::Poll;

use ndms_plugins::EditorMoves;

use super::super::project_save::SnapshotResult;
use super::*;
use crate::devices_editor::DeviceEditor;

/// The plug-in process of one editor.
struct Worker {
    requests: Receiver<HostCommand>,
    events: SyncSender<HostEvent>,
}

/// One track with a plug-in in each of two slots. Both editors are open.
struct Rig {
    ctx: Context,
    session: ProjectSession,
    editor: DeviceEditor,
    devices: [DeviceId; 2],
    workers: [Worker; 2],
}

impl Rig {
    fn new() -> Self {
        let mut session = ProjectSession::new(crate::project_template::new());
        let track = session.track_id(1).unwrap();
        let insert = |index| Command::InsertHostedPlugin {
            track,
            index,
            plugin_id: APPROVED,
        };
        session
            .apply(session.stamp(), &[insert(0), insert(1)])
            .unwrap();
        let devices = [0, 1].map(|slot| session.device_id(track, DeviceKind::Audio, slot).unwrap());
        let mut editor = DeviceEditor::default();
        let workers = devices.map(|device| {
            let (request, requests) = mpsc::sync_channel(1);
            let (events, receiver) = mpsc::sync_channel(16);
            editor.plugins.add_editor(ActiveEditor {
                target: Target {
                    track,
                    device,
                    generation: session.stamp().generation,
                    saved: SavedState::Insert(None),
                    plugin: APPROVED,
                    binary: None,
                },
                request,
                events: receiver,
                phase: Phase::EditorOpen,
                preparation: None,
                capture: None,
                snapshot: None,
                mcp: None,
                parameters: ParameterCard::default(),
                claims: Vec::new(),
                claim_version: 0,
                keys: Vec::new(),
                follow: Default::default(),
            });
            Worker { requests, events }
        });
        Self {
            ctx: Context::default(),
            session,
            editor,
            devices,
            workers,
        }
    }

    fn front(&self) -> Option<DeviceId> {
        (self.editor.plugins.editor.as_ref()).map(|editor| editor.target.device)
    }

    fn hear(&mut self, index: usize, event: HostEvent) {
        self.workers[index].events.send(event).unwrap();
        self.poll();
    }

    fn poll(&mut self) {
        self.editor.poll_plugin(&self.ctx, Some(&self.session));
    }

    fn save(&mut self) -> Poll<Result<Option<crate::playback::GraphChange>, String>> {
        self.editor
            .poll_project_snapshot(&self.ctx, Some(&mut self.session))
    }

    #[track_caller]
    fn asked(&self, index: usize) -> SyncSender<SnapshotResult> {
        match self.workers[index].requests.try_recv() {
            Ok(HostCommand::Snapshot(_, reply)) => reply,
            _ => panic!("the save did not ask editor {index}"),
        }
    }

    fn states(&self) -> [bool; 2] {
        let devices = &self.session.document().manifest()["tracks"][1]["devices"];
        [0, 1].map(|slot| devices[slot]["state"].is_string())
    }
}

fn settings(marker: u8) -> SnapshotResult {
    let mut bytes = b"bplist00".to_vec();
    bytes.resize(40, marker);
    let snapshot = Snapshot {
        picture: None,
        state: PluginState::from_bytes(APPROVED, bytes).unwrap(),
        values: Vec::new(),
    };
    Ok(Some((snapshot, Vec::new())))
}

fn moved(gestures: &[(u32, bool)]) -> HostEvent {
    HostEvent::Moved(
        0,
        EditorMoves {
            values: vec![(7, 0.5)],
            gestures: gestures.to_vec(),
            state_changed: false,
        },
    )
}

#[test]
fn f1715_every_open_editor_is_followed_and_a_hand_brings_its_own_to_the_front() {
    let mut rig = Rig::new();
    let [first, second] = rig.devices;
    assert_eq!(rig.front(), Some(second));

    // A plug-in that moves its own knob does not take the front.
    rig.hear(0, moved(&[]));
    assert_eq!(rig.front(), Some(second));
    assert!(rig.editor.plugins.live.follows(first));
    rig.hear(0, moved(&[(7, true)]));
    assert_eq!(rig.front(), Some(first));
    assert!(!rig.editor.plugins.live.follows(second));

    // Closing the front one leaves the other in its place.
    rig.hear(0, HostEvent::Closed);
    assert_eq!(rig.front(), Some(second));
    assert_eq!(rig.editor.plugins.editors().count(), 1);
    rig.hear(1, HostEvent::Closed);
    assert!(!rig.editor.has_plugin_editor());
}

#[test]
fn f1715_a_removed_device_closes_only_its_own_editor() {
    let mut rig = Rig::new();
    let [first, second] = rig.devices;
    let remove = Command::RemoveDevice { device: second };
    rig.session.apply(rig.session.stamp(), &[remove]).unwrap();
    rig.poll();
    assert_eq!(rig.front(), Some(first));
    assert_eq!(rig.editor.plugins.editors().count(), 1);
}

#[test]
fn f1715_a_project_save_takes_the_settings_of_every_editor() {
    let mut rig = Rig::new();
    assert_eq!(rig.editor.begin_project_snapshot(&rig.session), Ok(true));
    assert!(rig.save().is_pending());
    let [first, second] = [0, 1].map(|index| rig.asked(index));
    first.send(settings(1)).unwrap();
    assert!(rig.save().is_pending());
    assert_eq!(rig.states(), [false, false]);
    second.send(settings(2)).unwrap();
    assert!(matches!(
        rig.save(),
        Poll::Ready(Ok(Some(crate::playback::GraphChange::Replace)))
    ));
    assert_eq!(rig.states(), [true, true]);
    assert!(rig.editor.finish_project_snapshot(true).is_none());
    rig.poll();
    assert_eq!(rig.editor.plugins.editors().count(), 2);
}

#[test]
fn f1715_a_project_save_changes_nothing_when_one_editor_cannot_answer() {
    let mut rig = Rig::new();
    let before = rig.session.stamp();
    assert_eq!(rig.editor.begin_project_snapshot(&rig.session), Ok(true));
    assert!(rig.save().is_pending());
    let [first, second] = [0, 1].map(|index| rig.asked(index));
    first.send(settings(1)).unwrap();
    second.send(Err("stopped".into())).unwrap();
    assert!(matches!(rig.save(), Poll::Ready(Err(error)) if error == "stopped"));
    assert_eq!(rig.session.stamp(), before);
    assert!(rig.editor.finish_project_snapshot(false).is_none());
    // The stopped editor blocks the next save until the user dismisses it.
    assert!(rig.editor.begin_project_snapshot(&rig.session).is_err());
}

#[test]
fn f1715_any_of_the_open_windows_can_type_notes() {
    let mut rig = Rig::new();
    let layout = [Some(i32::from(b'A'))];
    assert!(rig.editor.editor_input(&rig.ctx, Some(&layout)).is_none());
    for index in 0..2 {
        let Ok(HostCommand::Claims(version, keys)) = rig.workers[index].requests.try_recv() else {
            panic!("editor {index} does not know the keys");
        };
        assert_eq!(keys, [i32::from(b'A')]);
        let pressed = ndms_plugins::EditorKeyEvent {
            token: i32::from(b'A'),
            down: true,
        };
        rig.hear(index, HostEvent::Keys(version, vec![pressed]));
        let typed = rig.editor.editor_input(&rig.ctx, Some(&layout)).unwrap();
        assert_eq!(typed.len(), 1);
        assert_eq!(rig.front(), Some(rig.devices[index]));
    }
}
