// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{GraphMap, StripIds};
use ndms_project::ProjectDocument;
use ndms_realtime::GraphStamp;
use ndms_session::{DeviceKind, ProjectSession, TrackId};

use super::{stamp, track_order};

/// The graph that hears live input, and its row for each track of the project. An edit drops no
/// key press (recording/EngineRecordingMidi.cpp 62-80), so this is the last published graph
/// while a newer one is prepared.
pub(super) struct LiveGraph {
    pub(super) stamp: GraphStamp,
    rows: Vec<Option<usize>>,
    order: Vec<u64>,
}

impl LiveGraph {
    /// A graph with the tracks of the project where the project has them.
    pub(super) fn of(session: &ProjectSession) -> Self {
        let tracks = track_order(session);
        Self {
            stamp: stamp(session),
            rows: (0..tracks.len()).map(Some).collect(),
            order: tracks.into_iter().map(u64::from).collect(),
        }
    }

    pub(super) fn order(&self) -> &[u64] {
        &self.order
    }

    /// Leaves out a track that the graph does not have yet.
    pub(super) fn rows(&self, tracks: impl IntoIterator<Item = usize>) -> Vec<usize> {
        (tracks.into_iter())
            .filter_map(|track| *self.rows.get(track)?)
            .collect()
    }
}

/// Plays a project and follows its edits as `Playback` does, without a device.
#[cfg(test)]
pub(crate) struct Follower {
    source: GraphSource,
    renderer: ndms_engine::Renderer,
}

#[cfg(test)]
impl Follower {
    pub(crate) fn new(session: &ProjectSession) -> Self {
        let document = session.document().clone();
        Self {
            renderer: ndms_engine::Renderer::prepare(&document, 48_000).unwrap(),
            source: GraphSource::new(session, document),
        }
    }

    pub(crate) fn render(&mut self, frames: usize) -> Vec<[f32; 2]> {
        let mut pcm = vec![[0.0; 2]; frames];
        for block in pcm.chunks_mut(128) {
            self.renderer.process(block);
        }
        pcm
    }

    /// Replace the graph with that of the edited project.
    pub(crate) fn follow(&mut self, session: &ProjectSession) -> GraphMap {
        let next = Self::new(session);
        let map = (next.source.after(&self.source)).expect("an edit of the same project");
        let mut previous = std::mem::replace(self, next);
        assert!(self.renderer.continue_from(&mut previous.renderer, &map));
        map
    }
}

const FOLLOW: [&str; 7] = [
    "followA",
    "followB",
    "chanceA",
    "chanceB",
    "followBeats",
    "jumpScene",
    "followBypass",
];

/// The project that a graph was prepared from. The next graph takes over from the last
/// published one, so an edit that was never published needs no care of its own.
pub(super) struct GraphSource {
    graph: ndms_engine::GraphSource,
    generation: u64,
}

impl GraphSource {
    /// `document` is what the graph renders. Its tracks and devices are those of the session.
    pub(super) fn new(session: &ProjectSession, document: ProjectDocument) -> Self {
        let devices = |track, kind| -> Vec<u64> {
            (0..)
                .map_while(|index| session.device_id(track, kind, index))
                .map(u64::from)
                .collect()
        };
        let tracks = (track_order(session).into_iter())
            .map(|track| StripIds {
                id: track.into(),
                // Only a MIDI track has an instrument. No device has the ID of a track.
                instrument: (session.device_id(track, DeviceKind::Instrument, 0))
                    .map_or(track.into(), u64::from),
                midi: devices(track, DeviceKind::Midi),
                effects: devices(track, DeviceKind::Audio),
            })
            .collect();
        Self {
            graph: ndms_engine::GraphSource {
                document,
                tracks,
                master: devices(TrackId::MASTER, DeviceKind::Audio),
            },
            generation: session.stamp().generation,
        }
    }

    pub(super) fn document(&self) -> &ProjectDocument {
        &self.graph.document
    }

    /// Where the state of the previous graph goes, or `None` for another project.
    pub(super) fn after(&self, previous: &Self) -> Option<GraphMap> {
        (self.generation == previous.generation).then(|| self.graph.after(&previous.graph))
    }

    pub(super) fn track_ids(&self) -> Vec<u64> {
        self.graph.tracks.iter().map(|strip| strip.id).collect()
    }

    pub(super) fn live(&self, stamp: GraphStamp, session: &ProjectSession) -> Option<LiveGraph> {
        (self.generation == session.stamp().generation).then(|| LiveGraph {
            stamp,
            rows: (track_order(session).into_iter())
                .map(|track| {
                    let id = u64::from(track);
                    (self.graph.tracks.iter()).position(|strip| strip.id == id)
                })
                .collect(),
            order: self.track_ids(),
        })
    }

    /// Whether the session still has the tracks and devices of this graph, in the same places.
    pub(super) fn same_layout(&self, session: &ProjectSession) -> bool {
        self.generation == session.stamp().generation
            && self.same_devices(&Self::new(session, session.document().clone()))
    }

    pub(super) fn same_devices(&self, other: &Self) -> bool {
        self.graph.tracks == other.graph.tracks && self.graph.master == other.graph.master
    }

    /// Whether a launched slot of this graph still plays the same thing from the same place.
    pub(super) fn same_slots(&self, session: &ProjectSession) -> bool {
        let slots = |document: &ProjectDocument, track: usize| {
            let mut rows = document.manifest()["tracks"][track]["sessionSlots"].clone();
            for row in rows.as_array_mut().into_iter().flatten() {
                // The player reads the follow rules again.
                if let Some(row) = row.as_object_mut() {
                    row.retain(|key, _| !FOLLOW.contains(&key.as_str()));
                }
            }
            rows
        };
        let tracks = track_order(session);
        self.generation == session.stamp().generation
            && (self.graph.tracks.iter().map(|strip| strip.id))
                .eq(tracks.iter().map(|&id| u64::from(id)))
            && (0..tracks.len())
                .all(|track| slots(self.document(), track) == slots(session.document(), track))
    }
}

#[cfg(test)]
mod tests {
    use ndms_engine::{EffectId, NodeId};
    use ndms_session::{Command, SessionScenePatch, SessionSlotPatch};
    use serde_json::{Value, json};

    use super::*;

    fn session(tracks: Value) -> ProjectSession {
        let manifest = json!({"formatVersion":39,"sceneCount":2,"tracks":tracks});
        ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
    }

    fn apply(session: &mut ProjectSession, commands: &[Command]) {
        session.apply_manual(session.stamp(), commands).unwrap();
    }

    fn sounds(pcm: &[[f32; 2]]) -> bool {
        pcm.iter().any(|frame| frame[0].abs() > 0.01)
    }

    #[test]
    fn implicit_synth_controls_survive_the_first_edit_and_undo() {
        let mut session = session(
            json!([{"type":1,"midiClips":[{"startBeat":0,"lengthBeats":8,
            "notes":[{"pitch":60,"start":0,"length":8}]}]}]),
        );
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let mut playing = Follower::new(&session);
        assert!(sounds(&playing.render(2048)));
        let cutoff = Command::SetDeviceParameter {
            device,
            index: 5,
            value: 0.18,
        };
        apply(&mut session, &[cutoff]);
        playing.follow(&session);
        assert!(sounds(&playing.render(512)));
        session.undo(session.stamp()).unwrap();
        playing.follow(&session);
        assert!(sounds(&playing.render(512)));
    }

    #[test]
    fn a_held_sampler_note_outlasts_its_controls_its_sample_and_its_program() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames: (0..8192)
                .map(|i| [(i % 53 - 26) as f32 / 128.; 2])
                .collect(),
        };
        for file in ["tone.wav", "other.wav"] {
            audio.write_pcm16(&root.join(file)).unwrap();
        }
        let manifest = json!({"formatVersion":39,"tracks":[{
            "type":1,"instrument":{"kind":1,"sampler":{"sample":"tone.wav"}},
            "midiClips":[{"startBeat":0,"lengthBeats":0.25,"notes":[
                {"pitch":60,"start":0,"length":0.25,"velocity":1.0}
            ]}]
        }]});
        std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(root).unwrap());
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let mut playing = Follower::new(&session);
        assert!(sounds(&playing.render(2048)));
        for (index, value, audible) in [(15, 0.2, true), (4, 0.2, true), (4, 0.75, false)] {
            let control = Command::SetDeviceParameter {
                device,
                index,
                value,
            };
            apply(&mut session, &[control]);
            playing.follow(&session);
            let pcm = playing.render(256);
            if audible {
                assert!(sounds(&pcm), "{index} {value}");
            } else {
                assert!(pcm[1..].iter().all(|frame| *frame == [0.; 2]));
            }
        }
        // The last start point was past the voice and ended it.
        session.undo(session.stamp()).unwrap();
        let mut playing = Follower::new(&session);
        assert!(sounds(&playing.render(2048)));
        let mut program = ndms_instruments::SamplerProgram::default();
        program.set_cuts(vec![1024]);
        for change in [
            Command::SetSamplerSample {
                device,
                sample: "other.wav".into(),
            },
            Command::SetSamplerProgram { device, program },
        ] {
            apply(&mut session, &[change]);
            playing.follow(&session);
            assert!(sounds(&playing.render(256)));
            session.undo(session.stamp()).unwrap();
            playing.follow(&session);
            assert!(sounds(&playing.render(256)));
        }
    }

    #[test]
    fn a_moved_insert_takes_its_state_to_the_new_slot() {
        for kind in [20, 29] {
            let devices = json!([{"builtinKind":kind},{"builtinKind":kind}]);
            let mut session = session(json!([{"type":0,"devices":devices}]));
            let track = session.track_id(0).unwrap();
            let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
            let insert = |slot| EffectId {
                node: NodeId::Track(0),
                slot: Some(slot),
            };
            let mut playing = Follower::new(&session);
            let control = Command::SetDeviceParameter {
                device,
                index: if kind == 20 { 6 } else { 4 },
                value: 0.5,
            };
            apply(&mut session, &[control]);
            let map = playing.follow(&session);
            for slot in [0, 1] {
                assert_eq!(map.insert_before(insert(slot)), Some(insert(slot)));
            }
            apply(&mut session, &[Command::MoveDevice { device, index: 1 }]);
            let map = playing.follow(&session);
            for slot in [0, 1] {
                assert_eq!(map.insert_before(insert(slot)), Some(insert(1 - slot)));
            }
        }
    }

    #[test]
    fn midi_effects_of_one_kind_that_change_places_start_again() {
        let notes = json!([{"pitch":60,"start":0,"length":8}]);
        let tracks = json!([{"type":1,"instrument":{"kind":0},
            "midiEffects":[{"kind":4},{"kind":4}],
            "midiClips":[{"startBeat":0,"lengthBeats":8,"notes":notes}]}]);
        let after = |edit: &[fn(ndms_session::DeviceId) -> Command]| {
            let mut session = session(tracks.clone());
            let track = session.track_id(0).unwrap();
            let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
            let mut playing = Follower::new(&session);
            playing.render(12_800);
            if !edit.is_empty() {
                let commands: Vec<_> = edit.iter().map(|command| command(device)).collect();
                apply(&mut session, &commands);
                playing.follow(&session);
            }
            playing.render(12_800)
        };
        let control = |device| Command::SetDeviceParameter {
            device,
            index: 0,
            value: 1.5,
        };
        let swap = |device| Command::MoveDevice { device, index: 1 };
        let unedited = after(&[]);
        assert!(sounds(&unedited));
        assert_eq!(after(&[control]), unedited);
        assert_ne!(after(&[swap]), unedited);
        assert_ne!(after(&[control, swap]), unedited);
    }

    #[test]
    fn a_launched_slot_outlasts_a_new_clock_only_where_and_as_it_was() {
        let mut session = session(json!([
            {"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":16}],
                "sessionSlots":[{"scene":0,"lengthBeats":1.0}]},
            {"type":0,"sessionSlots":[{"scene":1,"lengthBeats":1.5,"loop":true,"audio":{
                "sample":"synthetic.wav","lengthFrames":24_000,"warpEnabled":1}}]},
            {"type":2,"returnIndex":0}
        ]));
        let track = session.track_id(0).unwrap();
        let audio = session.track_id(1).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let source = GraphSource::new(&session, session.document().clone());
        let send = |value| Command::SetSend {
            track,
            bus: 0,
            value,
        };
        let length = |track, scene| Command::SetSessionSlotLength {
            track,
            scene,
            length_beats: 2.0,
        };
        let follow = SessionSlotPatch {
            follow_a: Some(4),
            follow_b: Some(9),
            jump_scene: Some(1),
            chance_a: Some(75),
            chance_b: Some(25),
            follow_beats: Some(2.),
            follow_bypass: Some(true),
            ..Default::default()
        };
        let next_scene = SessionScenePatch {
            follow_next_after_beats: Some(8.),
            ..Default::default()
        };
        let slot = |settings| Command::SetSessionSlot {
            track,
            scene: 0,
            settings,
        };
        for (commands, kept) in [
            (
                vec![send(0.75), Command::SetMute { track, value: true }],
                true,
            ),
            (
                vec![Command::SetDeviceBypass {
                    device,
                    bypassed: true,
                }],
                true,
            ),
            (
                vec![Command::SetSessionFollowEnabled { enabled: false }],
                true,
            ),
            (
                vec![Command::SetSessionScene {
                    scene: 0,
                    settings: next_scene,
                }],
                true,
            ),
            (vec![slot(follow)], true),
            (vec![Command::MoveTrack { track, index: 1 }], false),
            (vec![length(track, 0)], false),
            (vec![length(audio, 1)], false),
            (vec![Command::ClearSessionSlot { track, scene: 0 }], false),
            (vec![Command::DeleteTrack { track }], false),
        ] {
            apply(&mut session, &commands);
            assert_eq!(source.same_slots(&session), kept, "{commands:?}");
            // Mute is not a step of the history.
            while session.can_undo() {
                session.undo(session.stamp()).unwrap();
            }
            assert!(source.same_slots(&session), "undo of {commands:?}");
        }
    }
}
