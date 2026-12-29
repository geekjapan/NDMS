// SPDX-License-Identifier: AGPL-3.0-only

mod device;
pub use device::ProcessorCommand;

use ndms_session::{SessionAction, TrackId, TransportCommand};
use serde::{Deserialize, Serialize};

use crate::{Arrangement, ProjectView, script_track_id};

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QueuedLaunches {
    pub(crate) revision: Option<u64>,
    scenes: std::collections::BTreeSet<usize>,
    slots: std::collections::BTreeSet<(u32, usize)>,
}

impl QueuedLaunches {
    pub(crate) fn capture(
        revision: u64,
        scene: Option<usize>,
        slots: Vec<(TrackId, usize, bool)>,
        project: &ProjectView,
    ) -> Result<Self, crate::ScriptError> {
        let mut queued = Self {
            revision: Some(revision),
            scenes: scene.into_iter().collect(),
            ..Self::default()
        };
        if !slots.is_empty() {
            let parents: std::collections::BTreeMap<_, _> = project
                .tracks
                .iter()
                .map(|row| (row.id, u32::try_from(row.group_id).ok()))
                .collect();
            // A group cancellation covers queued descendants in the same row.
            for (track, scene, direct) in slots {
                if direct {
                    queued.scenes.insert(scene);
                }
                let mut id = script_track_id(track)
                    .ok_or(crate::ScriptError::Input("invalid queued track"))?;
                while queued.slots.insert((id, scene)) {
                    match parents.get(&id) {
                        Some(Some(parent)) => id = *parent,
                        Some(None) => break,
                        None => return Err(crate::ScriptError::Input("unknown queued track")),
                    }
                }
            }
        }
        Ok(queued)
    }
}

/// A live request issued by a script for the playback owner's confirmation.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PlaybackAction {
    Transport(TransportCommand),
    Session(SessionAction),
    Device {
        track: TrackId,
        slot: usize,
        command: ProcessorCommand,
    },
    AuditionRhythmVoice {
        track: TrackId,
        voice: u8,
        velocity: f32,
    },
    PreviewFile {
        sample_id: u64,
    },
    StopPreview,
    Recorder(RecorderCommand),
    SetLoopRecordMode {
        replace: bool,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RecorderCommand {
    #[serde(rename = "record_session_slot")]
    RecordSlot {
        #[serde(rename = "trackId")]
        track: TrackId,
        scene: usize,
    },
    #[serde(rename = "record_session_scene")]
    RecordScene {
        scene: usize,
    },
    #[serde(rename = "stop_session_record_slot")]
    StopSlot {
        #[serde(rename = "trackId")]
        track: TrackId,
    },
    #[serde(rename = "stop_session_record")]
    Stop {},
    RetryTake {},
}

impl PlaybackAction {
    pub(crate) fn cancellation_pending(self, project: &ProjectView) -> Option<bool> {
        let queued = &project.queued_launches;
        match self {
            Self::Session(SessionAction::CancelScene { scene }) => {
                Some(queued.scenes.contains(&scene))
            }
            Self::Session(SessionAction::CancelSlot { track, scene }) => {
                Some(script_track_id(track).is_some_and(|id| queued.slots.contains(&(id, scene))))
            }
            _ => None,
        }
    }

    pub(crate) fn validate(
        self,
        arrangement: &Arrangement,
        project: &ProjectView,
        known_track: impl Fn(u32, TrackId) -> bool,
    ) -> Result<(), &'static str> {
        use SessionAction::*;

        if matches!(self, Self::Session(CancelScene { .. } | CancelSlot { .. }))
            && project.queued_launches.revision.is_none()
        {
            return Err("no current Session launch snapshot, try again");
        }

        let track = |track| {
            let valid = script_track_id(track).is_some_and(|id| {
                known_track(id, track)
                    && project.tracks.iter().any(|track| {
                        track.id == id
                            && (matches!(track.kind.as_str(), "audio" | "instrument")
                                || (matches!(self, Self::Session(CancelSlot { .. }))
                                    && track.kind == "group"))
                    })
            });
            valid.then_some(()).ok_or("invalid Session playback track")
        };
        match self {
            Self::Device {
                track,
                slot,
                command,
            } => {
                if (track != TrackId::MASTER
                    && !script_track_id(track).is_some_and(|id| known_track(id, track)))
                    || !command.valid(project, track, slot)
                {
                    return Err("invalid built-in device command");
                }
                Ok(())
            }
            Self::AuditionRhythmVoice {
                track: target,
                voice,
                velocity,
            } => {
                let valid = script_track_id(target).is_some_and(|id| {
                    known_track(id, target)
                        && project
                            .tracks
                            .iter()
                            .any(|t| t.id == id && t.can_audition_rhythm)
                });
                if !valid || voice >= 8 || !(0.0..=1.0).contains(&velocity) {
                    return Err("invalid Rhythm audition request");
                }
                Ok(())
            }
            Self::PreviewFile { sample_id } => project
                .sample_import
                .as_ref()
                .filter(|sample| sample.sample_id() == sample_id)
                .map(|_| ())
                .ok_or("sample audition requires the approved sample"),
            Self::Recorder(action) => {
                use RecorderCommand::*;
                match action {
                    RecordSlot { track: id, scene } => {
                        track(id)?;
                        arrangement.validate_scene(scene)
                    }
                    RecordScene { scene } => arrangement.validate_scene(scene),
                    StopSlot { track: id } => track(id),
                    Stop {} | RetryTake {} => Ok(()),
                }
            }
            Self::StopPreview | Self::SetLoopRecordMode { .. } => Ok(()),
            Self::Transport(TransportCommand::Seek { beat }) if !(0.0..=1e8).contains(&beat) => {
                Err("invalid seek position")
            }
            Self::Session(LaunchScene { scene } | StopScene { scene } | CancelScene { scene }) => {
                arrangement.validate_scene(scene)
            }
            Self::Session(LaunchSlot {
                track: id,
                scene,
                velocity,
            }) => {
                if !(0.0..=1.0).contains(&velocity) {
                    return Err("invalid Session launch velocity");
                }
                track(id)?;
                arrangement.validate_scene(scene)
            }
            Self::Session(ReleaseSlot { track: id, scene } | CancelSlot { track: id, scene }) => {
                track(id)?;
                arrangement.validate_scene(scene)
            }
            Self::Session(StopSlot { track: id } | BackToArrangement { track: Some(id) }) => {
                track(id)
            }
            Self::Transport(_) | Self::Session(StopAll | BackToArrangement { track: None }) => {
                Ok(())
            }
        }
    }
}

#[cfg(feature = "worker")]
pub(crate) const RECORDER_OPERATIONS: &[(&str, &[&str])] = &[
    ("record_session_slot", &["trackId", "scene"]),
    ("record_session_scene", &["scene"]),
    ("stop_session_record_slot", &["trackId"]),
    ("stop_session_record", &[]),
    ("retry_take", &[]),
];

#[cfg(feature = "worker")]
pub(crate) fn is_recorder_control(name: &str) -> bool {
    RECORDER_OPERATIONS
        .iter()
        .any(|(operation, _)| *operation == name)
}

#[cfg(feature = "worker")]
pub(crate) fn is_transport_control(name: &str) -> bool {
    matches!(
        name,
        "play"
            | "stop"
            | "seek"
            | "preview_file"
            | "stop_preview"
            | "set_loop_record_mode"
            | "run_device_action"
            | "audition_rhythm_voice"
    )
}

#[cfg(feature = "worker")]
pub(crate) fn transport_action(
    name: &str,
    arguments: &str,
    project: &ProjectView,
) -> Result<PlaybackAction, &'static str> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Preview {
        path: String,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Mode {
        replace: bool,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Seek {
        beat: f64,
    }
    if !arguments.starts_with('{') || arguments.len() > 512 {
        return Err("invalid playback arguments");
    }
    Ok(match name {
        "play" if arguments == "{}" => PlaybackAction::Transport(TransportCommand::Play),
        "stop" if arguments == "{}" => PlaybackAction::Transport(TransportCommand::Stop),
        "stop_preview" if arguments == "{}" => PlaybackAction::StopPreview,
        "run_device_action" => return device::parse(arguments, project),
        "audition_rhythm_voice" => {
            let args =
                serde_json::from_str(arguments).map_err(|_| "invalid Rhythm preview arguments")?;
            let ndms_mcp::RhythmAudition {
                track,
                voice,
                velocity,
            } = ndms_mcp::parse_script_rhythm_audition(args)
                .map_err(|_| "expected a Rhythm track, voice and optional velocity")?;
            PlaybackAction::AuditionRhythmVoice {
                track,
                voice,
                velocity,
            }
        }
        "preview_file" => {
            let sample_id = serde_json::from_str::<Preview>(arguments)
                .ok()
                .and_then(|args| project.sample_import.as_ref()?.preview_id(&args.path))
                .ok_or("expected the approved sample reference")?;
            PlaybackAction::PreviewFile { sample_id }
        }
        "set_loop_record_mode" => {
            let Mode { replace } =
                serde_json::from_str(arguments).map_err(|_| "expected a boolean replace flag")?;
            PlaybackAction::SetLoopRecordMode { replace }
        }
        "seek" => {
            let Seek { beat } =
                serde_json::from_str(arguments).map_err(|_| "expected a numeric seek beat")?;
            if !beat.is_finite() || beat > 1e8 {
                return Err("invalid seek position");
            }
            PlaybackAction::Transport(TransportCommand::Seek {
                beat: beat.max(0.0),
            })
        }
        _ => return Err("invalid playback operation or arguments"),
    })
}

#[cfg(feature = "worker")]
pub(crate) const SESSION_OPERATIONS: &[(&str, &[&str])] = &[
    ("launch_scene", &["scene"]),
    ("launch_slot", &["trackId", "scene", "velocity"]),
    ("cancel_scene_launch", &["scene"]),
    ("cancel_slot_launch", &["trackId", "scene"]),
    ("stop_scene", &["scene"]),
    ("stop_slot", &["trackId"]),
    ("stop_all_session", &[]),
    ("release_slot", &["trackId", "scene"]),
    ("back_to_arrangement", &["trackId"]),
];

#[cfg(feature = "worker")]
pub(crate) fn session_action(
    operation: &str,
    arguments: &str,
) -> Result<SessionAction, &'static str> {
    #[derive(Deserialize)]
    #[serde(
        rename_all = "snake_case",
        rename_all_fields = "camelCase",
        deny_unknown_fields
    )]
    enum Arguments {
        LaunchScene {
            scene: usize,
        },
        LaunchSlot {
            track_id: TrackId,
            scene: usize,
            #[serde(default = "full_velocity")]
            velocity: f64,
        },
        CancelSceneLaunch {
            scene: usize,
        },
        CancelSlotLaunch {
            track_id: TrackId,
            scene: usize,
        },
        StopScene {
            scene: usize,
        },
        StopSlot {
            track_id: TrackId,
        },
        StopAllSession {},
        ReleaseSlot {
            track_id: TrackId,
            scene: usize,
        },
        BackToArrangement {
            track_id: Option<TrackId>,
        },
    }

    fn full_velocity() -> f64 {
        1.0
    }

    if !arguments.starts_with('{') {
        return Err("expected a Session playback arguments object");
    }
    let args = serde_json::from_str(&format!("{{\"{operation}\":{arguments}}}"))
        .map_err(|_| "invalid Session playback arguments")?;
    Ok(match args {
        Arguments::LaunchScene { scene } => SessionAction::LaunchScene { scene },
        Arguments::LaunchSlot {
            track_id,
            scene,
            velocity,
        } => {
            if !velocity.is_finite() {
                return Err("invalid Session launch velocity");
            }
            SessionAction::LaunchSlot {
                track: track_id,
                scene,
                velocity: velocity.clamp(0.0, 1.0) as f32,
            }
        }
        Arguments::CancelSceneLaunch { scene } => SessionAction::CancelScene { scene },
        Arguments::CancelSlotLaunch { track_id, scene } => SessionAction::CancelSlot {
            track: track_id,
            scene,
        },
        Arguments::StopScene { scene } => SessionAction::StopScene { scene },
        Arguments::StopSlot { track_id } => SessionAction::StopSlot { track: track_id },
        Arguments::StopAllSession {} => SessionAction::StopAll,
        Arguments::ReleaseSlot { track_id, scene } => SessionAction::ReleaseSlot {
            track: track_id,
            scene,
        },
        Arguments::BackToArrangement { track_id } => {
            SessionAction::BackToArrangement { track: track_id }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_view::Track;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[test]
    fn worker_session_playback_output_must_match_the_granted_snapshot() {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["sceneCount"] = json!(1);
        manifest["tracks"] = json!([{"type":0,"name":"Audio"},{"type":3,"name":"Group"}]);
        let document = document.with_manifest(manifest).unwrap();
        let tracks = document.manifest()["tracks"].as_array().unwrap();
        let arrangement =
            Arrangement::capture(&document, [(1, &tracks[0]), (2, &tracks[1])].into_iter());
        let project = ProjectView {
            queued_launches: QueuedLaunches {
                revision: Some(17),
                ..Default::default()
            },
            tracks: vec![
                Track::new(1, &tracks[0], |_| None),
                Track::new(2, &tracks[1], |_| None),
            ],
            ..ProjectView::default()
        };
        let decode =
            |action| serde_json::from_value::<PlaybackAction>(json!({"session":action})).unwrap();
        let validate = |action: PlaybackAction| {
            action.validate(&arrangement, &project, |id, _| [1, 2].contains(&id))
        };
        let valid = decode(json!({"launch_slot":{"track":1,"scene":0,"velocity":1}}));
        assert!(validate(valid).is_ok());
        for action in [
            json!({"cancel_scene":{"scene":0}}),
            json!({"cancel_slot":{"track":1,"scene":0}}),
            json!({"cancel_slot":{"track":2,"scene":0}}),
        ] {
            let cancel = decode(action);
            assert!(validate(cancel).is_ok());
            assert_eq!(cancel.cancellation_pending(&project), Some(false));
        }
        assert!(
            valid
                .validate(&arrangement, &project, |_, _| false)
                .is_err()
        );
        for action in [
            json!({"launch_slot":{"track":1,"scene":0,"velocity":1.1}}),
            json!({"launch_slot":{"track":1,"scene":1,"velocity":1}}),
            json!({"stop_slot":{"track":2}}),
            json!({"cancel_scene":{"scene":1}}),
            json!({"cancel_slot":{"track":3,"scene":0}}),
        ] {
            assert!(validate(decode(action)).is_err());
        }
        assert!(
            serde_json::from_value::<PlaybackAction>(json!({
                "session":{"stop_scene":{"scene":0,"extra":true}}
            }))
            .is_err()
        );
    }
}
