// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::DeviceEditor;
use ndms_plugins::BinaryFormat;

const PLUGIN: PluginId = PluginId::Vst2(0x4e44_4732);

struct Rig {
    ctx: Context,
    session: ProjectSession,
    editor: DeviceEditor,
    first: LearnTarget,
    second: LearnTarget,
    _folder: tempfile::TempDir,
}

/// The desktop's end of an editor whose worker is this test.
struct Worker {
    requests: Receiver<HostCommand>,
    events: SyncSender<HostEvent>,
}

impl Rig {
    fn new() -> Self {
        let mut session = ProjectSession::new(crate::project_template::new());
        let track = session.track_id(1).unwrap();
        let insert = |index| Command::InsertHostedPlugin {
            track,
            index,
            plugin_id: PLUGIN,
        };
        session
            .apply(session.stamp(), &[insert(0), insert(1)])
            .unwrap();
        let target = |slot| LearnTarget {
            track,
            device: session.device_id(track, DeviceKind::Audio, slot).unwrap(),
            plugin: PLUGIN,
        };
        let (first, second) = (target(0), target(1));
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Gain.so");
        std::fs::write(&path, b"synthetic binary identity, never executed").unwrap();
        let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve();
        let mut editor = DeviceEditor::default();
        editor
            .plugins
            .seed_reviewed_test_plugin(session.stamp().generation, PLUGIN, false, binary);
        Self {
            ctx: Context::default(),
            session,
            editor,
            first,
            second,
            _folder: folder,
        }
    }

    fn open(&mut self, target: LearnTarget, phase: Phase) -> Worker {
        let (request, requests) = mpsc::sync_channel(1);
        let (events, receiver) = mpsc::sync_channel(16);
        self.editor.plugins.editor = Some(ActiveEditor {
            target: Target {
                track: target.track,
                device: target.device,
                generation: self.session.stamp().generation,
                saved: SavedState::Insert(None),
                plugin: PLUGIN,
                binary: self.editor.plugins.binaries.approved(PLUGIN).cloned(),
            },
            request,
            events: receiver,
            phase,
            preparation: None,
            capture: None,
            snapshot: None,
            mcp: None,
            parameters: ParameterCard::default(),
            claims: Vec::new(),
            claim_version: 0,
            keys: Vec::new(),
        });
        Worker { requests, events }
    }

    fn learn(&mut self, target: LearnTarget) -> Result<(), &'static str> {
        self.editor.learn_lane(&self.session, target)
    }

    fn hear(&mut self, worker: &Worker, event: HostEvent) {
        worker.events.send(event).unwrap();
        assert!(
            self.editor
                .poll_plugin(&self.ctx, Some(&self.session))
                .is_none()
        );
    }

    fn poll(&mut self) -> Option<(LearnTarget, u32)> {
        self.editor.poll_lane_learn(&self.ctx)
    }

    fn phase(&self) -> &Phase {
        &self.editor.plugins.editor.as_ref().unwrap().phase
    }
}

impl Worker {
    fn learns(&self) -> bool {
        matches!(self.requests.try_recv(), Ok(HostCommand::Learn))
    }
}

#[test]
fn an_open_editor_listens_once_and_hands_over_the_first_touch() {
    let mut rig = Rig::new();
    let target = rig.first;
    let worker = rig.open(target, Phase::EditorOpen);
    let stamp = rig.session.stamp();
    assert_eq!(rig.learn(target), Ok(()));
    assert_eq!(rig.poll(), None);
    assert!(worker.learns());
    assert_eq!(rig.poll(), None);
    assert!(worker.requests.try_recv().is_err());
    rig.hear(&worker, HostEvent::Touched(7));
    assert_eq!(rig.poll(), Some((target, 7)));
    assert_eq!(rig.poll(), None);
    assert_eq!(rig.session.stamp(), stamp);
}

#[test]
fn learn_waits_for_a_worker_that_is_still_busy() {
    let mut rig = Rig::new();
    let worker = rig.open(rig.first, Phase::EditorOpen);
    let request = rig.editor.plugins.editor.as_ref().unwrap().request.clone();
    request
        .try_send(HostCommand::ReadParameters(vec![1]))
        .unwrap();
    assert_eq!(rig.learn(rig.first), Ok(()));
    rig.poll();
    assert!(matches!(
        worker.requests.try_recv(),
        Ok(HostCommand::ReadParameters(_))
    ));
    rig.poll();
    assert!(worker.learns());
}

#[test]
fn a_closed_editor_opens_again_before_it_listens() {
    let mut rig = Rig::new();
    let worker = rig.open(rig.first, Phase::EditorClosed);
    assert_eq!(rig.learn(rig.first), Ok(()));
    assert!(matches!(
        worker.requests.try_recv(),
        Ok(HostCommand::Reopen)
    ));
    rig.poll();
    assert!(worker.requests.try_recv().is_err());
    rig.hear(&worker, HostEvent::Window { open: true });
    rig.poll();
    assert!(worker.learns());

    // Closing the window before Learn started ends it.
    assert_eq!(rig.learn(rig.first), Ok(()));
    rig.hear(&worker, HostEvent::Window { open: false });
    rig.poll();
    rig.hear(&worker, HostEvent::Window { open: true });
    rig.poll();
    assert!(worker.requests.try_recv().is_err());
}

#[test]
fn a_plug_in_that_is_not_loaded_gets_its_own_editor_only_while_approved() {
    let mut rig = Rig::new();
    let target = rig.first;
    assert_eq!(rig.learn(target), Ok(()));
    let (pending, native) = rig.editor.plugins.pending_open.as_ref().unwrap();
    assert_eq!(pending.learn(), target);
    assert!(*native);
    assert_eq!(rig.poll(), None);
    assert_eq!(rig.learn(rig.second), Err(OTHER_EDITOR));
    assert_eq!(
        rig.editor.plugins.pending_open.as_ref().unwrap().0.learn(),
        target
    );

    let mut rig = Rig::new();
    rig.editor.plugins.binaries.withdraw_test_approval(PLUGIN);
    assert_eq!(rig.learn(rig.first), Err(UNAVAILABLE));
    assert!(rig.editor.plugins.pending_open.is_none());
}

#[test]
fn another_editor_or_a_closing_one_is_left_alone() {
    let mut rig = Rig::new();
    let worker = rig.open(rig.second, Phase::EditorOpen);
    assert_eq!(rig.learn(rig.first), Err(OTHER_EDITOR));
    rig.poll();
    assert!(worker.requests.try_recv().is_err());
    assert!(*rig.phase() == Phase::EditorOpen);

    let worker = rig.open(rig.first, Phase::Saving);
    assert_eq!(rig.learn(rig.first), Err(BUSY));
    rig.poll();
    assert!(worker.requests.try_recv().is_err());
    assert!(*rig.phase() == Phase::Saving);
}

#[test]
fn a_plug_in_without_a_window_shows_its_parameter_list() {
    let mut rig = Rig::new();
    let worker = rig.open(rig.first, Phase::ParametersClosed);
    assert_eq!(rig.learn(rig.first), Ok(()));
    assert!(*rig.phase() == Phase::ParametersOpen);
    rig.poll();
    assert!(worker.requests.try_recv().is_err());
}
