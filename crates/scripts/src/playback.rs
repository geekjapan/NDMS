// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{SessionAction, TrackId, TransportCommand};
use serde::{Deserialize, Serialize};

use crate::{Arrangement, ProjectView, script_track_id};

/// A live request issued by a script for the playback owner's confirmation.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PlaybackAction {
    Transport(TransportCommand),
    Session(SessionAction),
    PreviewFile { sample_id: u64 },
    StopPreview,
}

impl PlaybackAction {
    pub(crate) fn validate(
        self,
        arrangement: &Arrangement,
        project: &ProjectView,
        known_track: impl Fn(u32, TrackId) -> bool,
    ) -> Result<(), &'static str> {
        use SessionAction::*;

        let track = |track| {
            let valid = script_track_id(track).is_some_and(|id| {
                known_track(id, track)
                    && project.tracks.iter().any(|track| {
                        track.id == id && matches!(track.kind.as_str(), "audio" | "instrument")
                    })
            });
            valid.then_some(()).ok_or("invalid Session playback track")
        };
        match self {
            Self::PreviewFile { sample_id } => project
                .sample_import
                .as_ref()
                .filter(|sample| sample.sample_id() == sample_id)
                .map(|_| ())
                .ok_or("sample audition requires the approved sample"),
            Self::StopPreview => Ok(()),
            Self::Transport(TransportCommand::Seek { beat }) if !(0.0..=1e8).contains(&beat) => {
                Err("invalid seek position")
            }
            Self::Session(LaunchScene { scene } | StopScene { scene }) => {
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
            Self::Session(ReleaseSlot { track: id, scene }) => {
                track(id)?;
                arrangement.validate_scene(scene)
            }
            Self::Session(StopSlot { track: id } | BackToArrangement { track: Some(id) }) => {
                track(id)
            }
            Self::Session(CancelScene { .. } | CancelSlot { .. }) => {
                Err("unsupported Session playback action")
            }
            Self::Transport(_) | Self::Session(StopAll | BackToArrangement { track: None }) => {
                Ok(())
            }
        }
    }
}

#[cfg(feature = "worker")]
pub(crate) const SESSION_OPERATIONS: &[(&str, &[&str])] = &[
    ("launch_scene", &["scene"]),
    ("launch_slot", &["trackId", "scene", "velocity"]),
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
        assert!(
            valid
                .validate(&arrangement, &project, |_, _| false)
                .is_err()
        );
        for action in [
            json!({"launch_slot":{"track":1,"scene":0,"velocity":1.1}}),
            json!({"launch_slot":{"track":1,"scene":1,"velocity":1}}),
            json!({"stop_slot":{"track":2}}),
            json!({"cancel_scene":{"scene":0}}),
            json!({"cancel_slot":{"track":1,"scene":0}}),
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
