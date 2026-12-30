// SPDX-License-Identifier: AGPL-3.0-only
//! A playing Scale writes its own parameters (MidiScale.cpp 193-200 and 229 at ea4778c2).
//! The project saves them. Undo steps hold only the hand edits (EngineHistory.cpp 283-).

use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{
    Command, DeviceId, DeviceKind, MidiEffectAddress, ProjectSession, RackMidiEffect, TrackId,
    UndoGroup,
};
use serde_json::{Value, json};

const ROOT: usize = 0;
const TYPE: usize = 1;
/// A note that the default major scale does not have.
const FLAT_THIRD: usize = 3 + 3;
const FOLD: usize = 15;
const LEARN: usize = 19;

fn defaults() -> Vec<f32> {
    let kind = MidiEffectKind::Scale;
    (0..kind.param_count())
        .map(|index| kind.param(index).unwrap().default)
        .collect()
}

struct Project {
    session: ProjectSession,
    address: MidiEffectAddress,
}

impl Project {
    fn on_track() -> Self {
        let manifest = json!({"formatVersion": 39, "tracks": [
            {"type": 1, "instrument": {"kind": 0}, "midiEffects": [{"kind": 2}]}
        ]});
        Self::new(ProjectDocument::new(), manifest, None)
    }

    fn in_rack(kind: RackKind) -> Self {
        let chain = |name: &str| Chain {
            name: name.into(),
            midi: vec![Child {
                kind: 2,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut rack = RackState::empty(kind);
        rack.chains = vec![chain("Low"), chain("High")];
        let (document, reference) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let track = match kind {
            RackKind::Midi => json!({"type": 1, "instrument": {"kind": 0},
                "midiEffects": [{"kind": 6, "state": reference}]}),
            _ => json!({"type": 1, "instrument": {"kind": 3, "state": reference}}),
        };
        let child = RackMidiEffect { chain: 1, slot: 0 };
        let manifest = json!({"formatVersion": 39, "tracks": [track]});
        Self::new(document, manifest, Some(child))
    }

    fn new(document: ProjectDocument, manifest: Value, child: Option<RackMidiEffect>) -> Self {
        let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let device = (session.device_id(track, DeviceKind::Midi, 0))
            .or_else(|| session.device_id(track, DeviceKind::Instrument, 0))
            .unwrap();
        Self {
            session,
            address: MidiEffectAddress { device, child },
        }
    }

    fn track(&self) -> TrackId {
        self.session.track_id(0).unwrap()
    }

    fn device(&self) -> DeviceId {
        self.address.device
    }

    fn play(&mut self, values: &[(usize, f32)]) {
        self.session
            .keep_played_parameters(&[(self.address, values.to_vec())])
            .unwrap();
    }

    fn apply(&mut self, command: Command) {
        self.session
            .apply(self.session.stamp(), &[command])
            .unwrap();
    }

    fn set(&mut self, index: usize, value: f64) {
        let device = self.device();
        self.apply(match self.address.child {
            None => Command::SetDeviceParameter {
                device,
                index,
                value,
            },
            Some(child) => Command::SetRackDeviceParameter {
                rack: device,
                chain: child.chain,
                kind: DeviceKind::Midi,
                slot: child.slot,
                index,
                value,
            },
        });
    }

    fn rename(&mut self, name: &str) {
        let track = self.track();
        self.apply(Command::RenameTrack {
            track,
            name: name.into(),
        });
    }

    fn undo(&mut self) {
        self.session.undo(self.session.stamp()).unwrap();
    }

    fn redo(&mut self) {
        self.session.redo(self.session.stamp()).unwrap();
    }

    fn values(&self) -> Vec<f32> {
        let mut values = match self.address.child {
            None => {
                let track = &self.session.document().manifest()["tracks"][0];
                return ndms_midi_effects::parameter_values(&track["midiEffects"][0]).unwrap();
            }
            Some(child) => {
                let rack = self.session.rack_state(self.device()).unwrap();
                rack.chains[child.chain].midi[child.slot].params.clone()
            }
        };
        let filled = values.len();
        values.extend(defaults().into_iter().skip(filled));
        values
    }

    fn value(&self, index: usize) -> f32 {
        self.values()[index]
    }
}

fn everywhere(check: impl Fn(Project)) {
    check(Project::on_track());
    check(Project::in_rack(RackKind::Midi));
    check(Project::in_rack(RackKind::Instrument));
}

#[test]
fn played_values_are_saved_without_an_undo_step() {
    everywhere(|mut project| {
        assert!(!project.session.is_dirty());
        let stamp = project.session.stamp();
        project.play(&[(TYPE, 10.0), (FLAT_THIRD, 1.0)]);
        assert_eq!(project.session.stamp(), stamp);
        assert!(!project.session.is_saved_revision());
        let mut expected = defaults();
        expected[TYPE] = 10.0;
        expected[FLAT_THIRD] = 1.0;
        assert_eq!(project.values(), expected);
        assert!(project.session.is_dirty() && !project.session.can_undo());
        project.session.mark_saved();
        assert!(project.session.is_saved_revision() && !project.session.is_dirty());
        // The project already has these.
        project.play(&[(FLAT_THIRD, 1.0)]);
        assert!(project.session.is_saved_revision() && !project.session.is_dirty());
    });
}

#[test]
fn undo_and_redo_of_other_edits_leave_played_values() {
    everywhere(|mut project| {
        project.rename("First");
        project.set(FOLD, 1.0);
        project.set(LEARN, 1.0);
        project.play(&[(TYPE, 10.0), (FLAT_THIRD, 1.0)]);
        project.rename("Second");
        project.undo();
        // Turning Learn off, and the note that came after the last undo.
        project.play(&[(ROOT, 7.0)]);
        for (learn, fold) in [(0.0, 1.0), (0.0, 0.0), (0.0, 0.0)] {
            project.undo();
            assert_eq!((project.value(LEARN), project.value(FOLD)), (learn, fold));
            assert_eq!((project.value(ROOT), project.value(FLAT_THIRD)), (7.0, 1.0));
        }
        assert!(!project.session.can_undo());
        for _ in 0..4 {
            project.redo();
            assert_eq!((project.value(ROOT), project.value(FLAT_THIRD)), (7.0, 1.0));
        }
        assert_eq!((project.value(LEARN), project.value(FOLD)), (1.0, 1.0));
        assert!(!project.session.can_redo());
    });
}

#[test]
fn an_edit_of_the_same_control_undoes_to_its_own_value() {
    everywhere(|mut project| {
        project.set(ROOT, 2.0);
        project.play(&[(ROOT, 7.0)]);
        project.rename("Later");
        project.undo();
        assert_eq!(project.value(ROOT), 7.0);
        project.undo();
        assert_eq!(project.value(ROOT), 0.0);
        project.redo();
        assert_eq!(project.value(ROOT), 7.0);
    });
}

#[test]
fn values_stay_with_their_device_when_the_rack_or_the_track_changes() {
    let mut project = Project::in_rack(RackKind::Midi);
    let rack = project.device();
    project.apply(Command::MoveRackChain {
        rack,
        chain: 1,
        index: 0,
    });
    project.address.child.as_mut().unwrap().chain = 0;
    project.play(&[(FLAT_THIRD, 1.0)]);
    // Before the move this slot was the other chain's.
    project.undo();
    assert_eq!(project.value(FLAT_THIRD), 0.0);
    project.redo();
    assert_eq!(project.value(FLAT_THIRD), 1.0);

    let mut project = Project::on_track();
    let (track, device) = (project.track(), project.device());
    project.apply(Command::RemoveDevice { device });
    project.undo();
    project.play(&[(FLAT_THIRD, 1.0)]);
    project.redo();
    let manifest = project.session.document().manifest();
    assert_eq!(manifest["tracks"][0]["midiEffects"], json!([]));
    project.undo();
    assert_eq!(project.session.track_id(0), Some(track));
    assert_eq!(project.value(FLAT_THIRD), 1.0);
}

#[test]
fn an_edit_made_before_a_played_value_takes_it_over() {
    everywhere(|mut project| {
        let track = project.track();
        let rename = Command::RenameTrack {
            track,
            name: "Edited".into(),
        };
        let empty = project
            .session
            .preview(project.session.stamp(), &[])
            .unwrap();
        let edit = project
            .session
            .preview(project.session.stamp(), &[rename])
            .unwrap();
        project.play(&[(ROOT, 7.0)]);
        project.play(&[(FLAT_THIRD, 1.0)]);
        let stamp = project.session.stamp();
        assert_eq!(project.session.commit_preview(empty).unwrap(), stamp);
        assert!(!project.session.can_undo());
        project.session.commit_preview(edit).unwrap();
        let played = |project: &Project| (project.value(ROOT), project.value(FLAT_THIRD));
        assert_eq!(played(&project), (7.0, 1.0));
        let name =
            |project: &Project| project.session.document().manifest()["tracks"][0]["name"].clone();
        assert_eq!(name(&project), "Edited");
        project.undo();
        assert_ne!(name(&project), "Edited");
        assert_eq!(played(&project), (7.0, 1.0));
    });
}

#[test]
fn an_edit_of_the_control_itself_wins_over_the_value_played_meanwhile() {
    let mut project = Project::on_track();
    let set = Command::SetDeviceParameter {
        device: project.device(),
        index: ROOT,
        value: 4.0,
    };
    let edit = project
        .session
        .preview(project.session.stamp(), &[set])
        .unwrap();
    project.play(&[(ROOT, 7.0), (FLAT_THIRD, 1.0)]);
    project.session.commit_preview(edit).unwrap();
    assert_eq!((project.value(ROOT), project.value(FLAT_THIRD)), (4.0, 1.0));
    project.undo();
    assert_eq!((project.value(ROOT), project.value(FLAT_THIRD)), (7.0, 1.0));
}

#[test]
fn an_edit_in_progress_goes_on_as_one_undo_step() {
    let mut project = Project::on_track();
    let mut group = UndoGroup::default();
    let device = project.device();
    for (index, value) in [2.0, 3.0, 4.0].into_iter().enumerate() {
        let command = Command::SetDeviceParameter {
            device,
            index: 2,
            value,
        };
        let session = &mut project.session;
        let preview = session.preview(session.stamp(), &[command]).unwrap();
        group
            .commit(session, |session| session.commit_preview(preview))
            .unwrap();
        project.play(&[(ROOT, index as f32 + 1.0)]);
    }
    assert_eq!(project.value(2), 4.0);
    project.undo();
    assert_eq!((project.value(2), project.value(ROOT)), (0.0, 3.0));
    assert!(!project.session.can_undo());
}

#[test]
fn invalid_writes_change_nothing() {
    let mut project = Project::on_track();
    let stamp = project.session.stamp();
    let address = project.address;
    let mut keep = |address, values: &[(usize, f32)]| {
        project
            .session
            .keep_played_parameters(&[(address, values.to_vec())])
            .unwrap_err()
    };
    keep(address, &[(FLAT_THIRD, 1.0), (ROOT, f32::NAN)]);
    keep(address, &[(ROOT, 12.0)]);
    let child = Some(RackMidiEffect { chain: 0, slot: 0 });
    keep(MidiEffectAddress { child, ..address }, &[(FLAT_THIRD, 1.0)]);
    assert_eq!(project.session.stamp(), stamp);
    assert_eq!(project.values(), defaults());
}
