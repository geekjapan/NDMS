// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{Renderer, freeze_blob::FrozenState};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::json;

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0, "name":"Left", "volume":0.5},
        {"type":0, "name":"Right", "volume":0.75},
        {"type":3, "name":"Group"}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn freeze(session: &ProjectSession, index: usize, signal: [f32; 2]) -> Command {
    let capture = Audio {
        sample_rate: 48_000,
        frames: vec![signal; 480],
    };
    Command::SetTrackFreeze {
        track: session.track_id(index).unwrap(),
        state: Some(FrozenState::capture(session.document().manifest(), capture, 0).unwrap()),
    }
}

fn pcm(document: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(document, 48_000)
        .unwrap()
        .render(512, 37)
        .unwrap()
        .frames
}

#[test]
fn batch_freeze_survives_save_undo_redo_and_unfreeze() {
    let mut s = session();
    let original = pcm(s.document());
    let left = s.track_id(0).unwrap();
    let right = s.track_id(1).unwrap();
    let commands = [freeze(&s, 0, [0.125, 0.0]), freeze(&s, 1, [0.0, -0.25])];
    let stamp = s.stamp();
    s.apply(stamp, &commands).unwrap();
    let frozen = pcm(s.document());
    assert!(frozen[0][0] > 0.04 && frozen[0][1] < -0.1);
    assert!(frozen[480..].iter().all(|frame| *frame == [0.0; 2]));
    assert_eq!(s.document().staged_plugin_states().count(), 2);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("group-freeze.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(pcm(&reopened), frozen);
    s.mark_saved_as(reopened).unwrap();
    s.undo(s.stamp()).unwrap();
    assert_eq!(pcm(s.document()), original);
    assert!(!s.can_undo());
    s.redo(s.stamp()).unwrap();
    assert_eq!(pcm(s.document()), frozen);
    s.apply(
        s.stamp(),
        &[Command::SetTrackFreeze {
            track: left,
            state: None,
        }],
    )
    .unwrap();
    let one = pcm(s.document());
    assert_eq!(one[0], [0.0, frozen[0][1]]);
    s.apply(
        s.stamp(),
        &[Command::SetTrackFreeze {
            track: right,
            state: None,
        }],
    )
    .unwrap();
    assert_eq!(pcm(s.document()), original);
    s.undo(s.stamp()).unwrap();
    assert_eq!(pcm(s.document()), one);
    assert_eq!(pcm(&ProjectDocument::open(&path).unwrap()), frozen);
}

#[test]
fn stale_or_invalid_freeze_never_partially_stages_a_batch() {
    let mut s = session();
    let stamp = s.stamp();
    let a = freeze(&s, 0, [0.1; 2]);
    let disallowed = freeze(&s, 2, [0.2; 2]);
    assert!(s.apply(stamp, &[a.clone(), disallowed]).is_err());
    assert_eq!(s.stamp(), stamp);
    assert!(!s.can_undo());
    assert_eq!(s.document().staged_plugin_states().count(), 0);
    s.apply(
        stamp,
        &[Command::SetVolume {
            track: s.track_id(0).unwrap(),
            value: 0.25,
        }],
    )
    .unwrap();
    assert!(s.apply(stamp, &[a]).is_err());
    assert_eq!(s.document().staged_plugin_states().count(), 0);
    let malformed = Audio {
        sample_rate: 48_000,
        frames: vec![[f32::NAN, 0.0]; 2],
    };
    assert!(FrozenState::capture(s.document().manifest(), malformed, 0).is_err());
}

fn bounce(signal: [f32; 2]) -> ndms_project::PreparedAudio {
    ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![signal; 480],
        }),
        2,
    )
    .unwrap()
}

fn edit_bounce(
    s: &mut ProjectSession,
    track: ndms_session::TrackId,
    edit: ndms_session::live_freeze::Edit,
) {
    s.apply(s.stamp(), &[Command::EditTrackBounce { track, edit }])
        .unwrap();
}

#[test]
fn live_freeze_survives_reordering_save_as_editing_and_flatten_undo() {
    use ndms_session::live_freeze::{Capture, Edit};

    let document = session().document().clone();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["sends"] = json!([0.25]);
    manifest["tracks"][0]["sendPre"] = json!([true]);
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type": 2, "name": "Room", "returnIndex": 0, "volume": 0.5
    }));
    let mut s = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let source = s.track_id(0).unwrap();
    s.apply(
        s.stamp(),
        &[Command::SetSolo {
            track: source,
            value: true,
        }],
    )
    .unwrap();
    let preview = s
        .command_snapshot()
        .preview_track_bounce(source, Capture::Start, bounce([0.25, 0.125]))
        .unwrap();
    s.commit_preview(preview).unwrap();

    let link = s.live_freeze_link(source).unwrap();
    assert_eq!(s.track_index(link.bounce), Some(1));
    assert!(s.document().manifest()["tracks"][0]["mute"] == true);
    assert!(s.document().manifest()["tracks"][1]["solo"] == true);
    let first = pcm(s.document());
    assert!(
        first
            .iter()
            .any(|&[left, right]| left > 0.08 && right > 0.04)
    );

    assert_eq!(
        s.document().manifest()["tracks"][1]["sendPre"],
        json!([true])
    );
    let grant = s
        .document()
        .arrangement_sample_references()
        .next()
        .unwrap()
        .to_owned();
    assert!(s.document().resolve_sample(&grant).is_ok());
    edit_bounce(&mut s, source, Edit::Unlink);
    assert!(s.document().resolve_sample(&grant).is_err());
    s.undo(s.stamp()).unwrap();
    assert_eq!(pcm(s.document()), first);

    s.apply(
        s.stamp(),
        &[Command::MoveTrack {
            track: link.bounce,
            index: 0,
        }],
    )
    .unwrap();
    assert_eq!(s.track_index(link.bounce), Some(0));
    assert_eq!(s.live_freeze_link(link.bounce).unwrap().source, source);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("live-freeze.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(first, pcm(&reopened));
    let durable_sample = reopened.arrangement_sample_references().next().unwrap();
    assert!(
        reopened
            .resolve_sample(durable_sample)
            .unwrap()
            .starts_with(path.canonicalize().unwrap())
    );
    s.mark_saved_as(reopened).unwrap();

    edit_bounce(&mut s, link.bounce, Edit::Begin);
    assert!(s.live_freeze_link(source).unwrap().editing);
    s.apply(
        s.stamp(),
        &[Command::RenameTrack {
            track: source,
            name: "Source edited".into(),
        }],
    )
    .unwrap();
    assert_eq!(pcm(s.document()), vec![[0.0, 0.0]; 512]);
    edit_bounce(&mut s, source, Edit::Discard);
    assert_eq!(pcm(s.document()), first);
    assert_eq!(
        s.document().manifest()["tracks"][1]["name"],
        "Source edited"
    );
    edit_bounce(&mut s, source, Edit::Begin);

    let replacement = s
        .command_snapshot()
        .preview_track_bounce(source, Capture::Done, bounce([-0.25, -0.125]))
        .unwrap();
    s.commit_preview(replacement).unwrap();
    assert!(!s.live_freeze_link(source).unwrap().editing);
    let second = pcm(s.document());
    assert!(
        second
            .iter()
            .any(|&[left, right]| left < -0.08 && right < -0.04)
    );
    let edited = root.path().join("re-frozen.nota");
    ndms_storage::save_as(s.document(), &edited).unwrap();
    assert_eq!(pcm(&ProjectDocument::open(&edited).unwrap()), second);

    edit_bounce(&mut s, source, Edit::FlattenLink);
    assert!(s.track_index(source).is_none());
    assert!(s.live_freeze_link(link.bounce).is_none());
    assert_eq!(s.document().manifest()["tracks"][0]["name"], "Left");
    assert_eq!(pcm(s.document()), second);
    s.undo(s.stamp()).unwrap();
    assert_eq!(s.live_freeze_link(link.bounce).unwrap().source, source);
    assert_eq!(pcm(s.document()), second);
    s.undo(s.stamp()).unwrap();
    assert!(s.live_freeze_link(source).unwrap().editing);
    edit_bounce(&mut s, source, Edit::Discard);
    assert_eq!(pcm(s.document()), first);

    let active = s.live_freeze_link(source).unwrap().bounce;
    s.delete_tracks(s.stamp(), &[active]).unwrap();
    assert!(s.live_freeze_link(source).is_none());
    assert!(s.document().manifest()["tracks"][s.track_index(source).unwrap()]["solo"] == true);
    s.undo(s.stamp()).unwrap();
    assert_eq!(pcm(s.document()), first);
}

#[test]
fn live_freeze_rejects_routed_or_stale_bounces_without_publishing_assets() {
    use ndms_session::live_freeze::Capture;
    let mut s = session();
    let source = s.track_id(0).unwrap();
    let other = s.track_id(1).unwrap();
    let preview = s
        .command_snapshot()
        .preview_track_bounce(source, Capture::Start, bounce([0.25; 2]))
        .unwrap();
    s.apply(
        s.stamp(),
        &[Command::SetTrackOutput {
            track: other,
            output: ndms_session::TrackOutput::Track { track: source },
        }],
    )
    .unwrap();
    assert!(s.commit_preview(preview).is_err());
    let stamp = s.stamp();
    assert!(
        s.command_snapshot()
            .preview_track_bounce(source, Capture::Start, bounce([0.25; 2]))
            .is_err()
    );
    assert_eq!(s.stamp(), stamp);
    assert!(s.live_freeze_link(source).is_none());
    assert_eq!(s.document().arrangement_sample_references().count(), 0);
    assert_eq!(s.document().sample_files().count(), 0);
}

#[test]
fn flatten_in_place_freeze_reads_portable_pcm_and_undo_restores_original_freeze() {
    use ndms_engine::freeze_blob::Frozen;
    use ndms_session::live_freeze::Capture;
    let mut s = session();
    let before = s.document().manifest()["tracks"][0].clone();
    let track = s.track_id(0).unwrap();
    let command = freeze(&s, 0, [0.125, -0.25]);
    s.apply(s.stamp(), &[command]).unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("in-place.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    let doc = ProjectDocument::open(&path).unwrap();
    let frozen = Frozen::read_track(&doc, 0, 48_000.0).unwrap();
    let tempo = ndms_transport::TempoMap::from_manifest(doc.manifest()).unwrap();
    let audio = frozen.flattened_audio(&tempo, 48_000).unwrap();
    assert_eq!(audio.frames, vec![[0.125, -0.25]; 480]);
    s.mark_saved_as(doc).unwrap();
    let frozen_manifest = s.document().manifest().clone();
    let asset = ndms_project::PreparedAudio::stage(audio, 2).unwrap();
    let preview = s
        .command_snapshot()
        .preview_track_bounce(track, Capture::Flatten, asset)
        .unwrap();
    s.commit_preview(preview).unwrap();
    assert!(s.track_index(track).is_none());
    let row = &s.document().manifest()["tracks"][0];
    assert_eq!(row["name"], before["name"]);
    assert_eq!(row["volume"], before["volume"]);
    assert_eq!(row["audioClips"][0]["lengthFrames"], 480);
    assert!(row["frozenState"].is_null());
    s.undo(s.stamp()).unwrap();
    assert_eq!(s.document().manifest(), &frozen_manifest);
}

#[test]
fn save_as_does_not_reinterpret_stale_links_or_opaque_nota_metadata() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0, "name":"Left", "mute":true, "liveFreezeSource":19, "futureFreezeData":{"keep":[1, 2]}},
        {"type":0, "name":"Other", "liveFreezeBounce":42}
    ]);
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("original.nota");
    let saved =
        ndms_storage::save_as(&document.with_manifest(manifest).unwrap(), &original).unwrap();
    let opaque = br#"[{"Source":0,"Frozen":402,"Revision":2,"FutureEditData":"keep"}]"#;
    std::fs::write(original.join("freeze-links.json"), opaque).unwrap();
    let reopened = ProjectDocument::open(&original).unwrap();
    let s = ProjectSession::new(reopened);
    assert!(s.live_freeze_link(s.track_id(0).unwrap()).is_none());
    assert!(s.live_freeze_link(s.track_id(1).unwrap()).is_none());
    let destination = root.path().join("copy.nota");
    let copy = ndms_storage::save_as(s.document(), &destination).unwrap();
    assert_eq!(copy.manifest(), saved.manifest());
    assert_eq!(
        std::fs::read(destination.join("freeze-links.json")).unwrap(),
        opaque
    );
}

const LEGACY_LINKS: &[u8] = br#"[
  { "Source": 0, "Frozen": 1, "Revision": 7 }
]"#;

fn legacy_live_freeze_project(root: &std::path::Path, sidecar: &[u8]) -> std::path::PathBuf {
    let path = root.join("legacy.nota");
    let sample = "samples/00000000000000000000000000000001.wav";
    std::fs::create_dir_all(path.join("samples")).unwrap();
    std::fs::copy(bounce([0.25, 0.125]).path(), path.join(sample)).unwrap();
    let manifest = json!({
        "formatVersion": 39,
        "tracks": [
            {"type": 1, "name": "Source", "mute": true, "solo": false, "armed": false},
            {"type": 0, "name": "Source (frozen)", "pan": 0.25,
             "audioClips": [{"sample": sample, "startBeat": 0, "active": true, "lengthFrames": 480}]},
            {"type": 0, "name": "Native", "mute": true, "liveFreezeSource": 0},
            {"type": 0, "name": "Native (frozen)", "liveFreezeBounce": 0},
            {"type": 0, "name": "Unrelated"}
        ]
    });
    std::fs::write(
        path.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(path.join("freeze-links.json"), sidecar).unwrap();
    path
}

fn freeze_sidecar_at(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(path.join("freeze-links.json")).unwrap()).unwrap()
}

#[test]
fn legacy_live_freeze_roundtrips_with_stable_identity_across_save_and_history() {
    use ndms_session::live_freeze::{Capture, Edit};

    let root = tempfile::tempdir().unwrap();
    let path = legacy_live_freeze_project(root.path(), LEGACY_LINKS);
    let original = std::fs::read(path.join("project.json")).unwrap();
    let mut s = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let source = s.track_id(0).unwrap();
    let bounce_track = s.track_id(1).unwrap();
    let native = s.track_id(2).unwrap();
    let native_bounce = s.track_id(3).unwrap();
    assert!(!s.is_dirty());
    assert!(!s.can_undo());
    assert!(!s.live_freeze_link(source).unwrap().editing);
    assert_eq!(s.live_freeze_link(bounce_track).unwrap().source, source);
    assert_eq!(s.live_freeze_link(native).unwrap().bounce, native_bounce);
    assert_eq!(std::fs::read(path.join("project.json")).unwrap(), original);
    assert_eq!(
        std::fs::read(path.join("freeze-links.json")).unwrap(),
        LEGACY_LINKS
    );

    let unchanged = root.path().join("unchanged.nota");
    ndms_storage::save_as(s.document(), &unchanged).unwrap();
    assert_eq!(
        std::fs::read(unchanged.join("freeze-links.json")).unwrap(),
        LEGACY_LINKS
    );

    s.apply(
        s.stamp(),
        &[
            Command::MoveTrack {
                track: bounce_track,
                index: 4,
            },
            Command::RenameTrack {
                track: source,
                name: "Renamed source".into(),
            },
        ],
    )
    .unwrap();
    edit_bounce(&mut s, source, Edit::Begin);
    s.apply(
        s.stamp(),
        &[
            Command::SetSolo {
                track: source,
                value: true,
            },
            Command::SetCue {
                track: source,
                value: true,
            },
        ],
    )
    .unwrap();
    let editing_tracks = s.document().manifest()["tracks"].clone();
    let reordered = root.path().join("reordered.nota");
    let saved = ndms_storage::save_as(s.document(), &reordered).unwrap();
    assert_eq!(
        freeze_sidecar_at(&reordered),
        json!([{"Source": 0, "Frozen": 4, "Revision": 7}])
    );
    let projected_path = reordered.join("project.json");
    let disk_manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&projected_path).unwrap()).unwrap();
    let links = freeze_sidecar_at(&reordered);
    let legacy_source = links[0]["Source"].as_u64().unwrap() as usize;
    let legacy_bounce = links[0]["Frozen"].as_u64().unwrap() as usize;
    let disk = &disk_manifest["tracks"];
    // ProjectService restores solo before LoadFreezeLinks mutes the source.
    assert_eq!(disk[legacy_source]["mute"], true);
    assert_eq!(disk[legacy_source]["solo"], false);
    assert_eq!(disk[legacy_source]["cue"], false);
    assert_eq!(disk[legacy_bounce]["solo"], true);
    assert_ne!(disk[legacy_bounce]["mute"], true);
    assert_eq!(disk[legacy_bounce]["cue"], true);
    let reopened = ProjectSession::new(ProjectDocument::open(&reordered).unwrap());
    for index in [legacy_source, legacy_bounce] {
        for field in ["mute", "solo", "muteBeforeSolo", "cue", "armed", "monitor"] {
            assert_eq!(
                reopened.document().manifest()["tracks"][index].get(field),
                editing_tracks[index].get(field),
                "{field} on track {index}"
            );
        }
    }
    assert!(
        reopened
            .live_freeze_link(reopened.track_id(4).unwrap())
            .unwrap()
            .editing
    );
    s.mark_saved_as(saved).unwrap();

    let preview = s
        .command_snapshot()
        .preview_track_bounce(source, Capture::Done, bounce([-0.25, -0.125]))
        .unwrap();
    s.commit_preview(preview).unwrap();
    let refrozen = root.path().join("refrozen.nota");
    let saved = ndms_storage::save_as(s.document(), &refrozen).unwrap();
    assert_eq!(
        freeze_sidecar_at(&refrozen),
        json!([{"Source": 0, "Frozen": 4, "Revision": 8}])
    );
    s.mark_saved_as(saved).unwrap();

    edit_bounce(&mut s, source, Edit::Unlink);
    assert!(s.live_freeze_link(source).is_none());
    let unlinked = root.path().join("unlinked.nota");
    let saved = ndms_storage::save_as(s.document(), &unlinked).unwrap();
    assert!(!unlinked.join("freeze-links.json").exists());
    s.mark_saved_as(saved).unwrap();
    s.undo(s.stamp()).unwrap();
    assert_eq!(s.live_freeze_link(source).unwrap().bounce, bounce_track);
    let restored = root.path().join("restored.nota");
    ndms_storage::save_as(s.document(), &restored).unwrap();
    assert_eq!(
        freeze_sidecar_at(&restored),
        json!([{"Source": 0, "Frozen": 4, "Revision": 8}])
    );
    s.redo(s.stamp()).unwrap();
    assert!(s.live_freeze_link(source).is_none());
    assert_eq!(s.live_freeze_link(native_bounce).unwrap().source, native);
    assert_eq!(std::fs::read(path.join("project.json")).unwrap(), original);
    assert_eq!(
        std::fs::read(path.join("freeze-links.json")).unwrap(),
        LEGACY_LINKS
    );
}

#[test]
fn legacy_live_freeze_leaves_bad_or_unknown_sidecars_opaque() {
    let oversized = vec![b' '; 1024 * 1024 + 1];
    for sidecar in [
        br#"[{"Source":0,"Frozen":1,"Revision":7,"Unknown":true}]"#.as_slice(),
        br#"[{"Source":0,"Frozen":1,"Frozen":4,"Revision":7}]"#.as_slice(),
        br#"[{"Source":0,"Frozen":1,"Revision":7},{"Source":4,"Frozen":1,"Revision":0}]"#
            .as_slice(),
        br#"[{"Source":0,"Frozen":4,"Revision":7}]"#.as_slice(),
        br#"[{"Source":2,"Frozen":3,"Revision":7}]"#.as_slice(),
        br#"[{"Source":0,"Frozen":99,"Revision":7}]"#.as_slice(),
        br#"[{"Source":0,"Frozen":0,"Revision":7}]"#.as_slice(),
        br#"[{"Source":0,"Frozen":1,"Revision":-1}]"#.as_slice(),
        br#"[{"Source":0,"Frozen":1}"#.as_slice(),
        oversized.as_slice(),
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = legacy_live_freeze_project(root.path(), sidecar);
        let mut s = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert!(s.live_freeze_link(s.track_id(0).unwrap()).is_none());
        assert!(s.live_freeze_link(s.track_id(2).unwrap()).is_some());
        let retained = root.path().join("retained.nota");
        ndms_storage::save_as(s.document(), &retained).unwrap();
        assert!(std::fs::read(retained.join("freeze-links.json")).unwrap() == sidecar);
        let source = s.track_id(0).unwrap();
        s.apply(
            s.stamp(),
            &[Command::MoveTrack {
                track: source,
                index: 3,
            }],
        )
        .unwrap();
        let unsupported = root.path().join("unsupported.nota");
        assert!(matches!(
            ndms_storage::save_as(s.document(), &unsupported),
            Err(ndms_storage::SaveError::Metadata(name)) if name == "freeze-links.json"
        ));
        assert!(!unsupported.exists());
    }
}

#[cfg(unix)]
#[test]
fn legacy_live_freeze_refuses_symlinks_and_changed_managed_source() {
    let root = tempfile::tempdir().unwrap();
    let path = legacy_live_freeze_project(root.path(), LEGACY_LINKS);
    let sidecar = path.join("freeze-links.json");
    let original = ProjectDocument::open(&path).unwrap();
    let foreign = root.path().join("elsewhere.json");
    std::fs::rename(&sidecar, &foreign).unwrap();
    std::os::unix::fs::symlink(&foreign, &sidecar).unwrap();
    let observed = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert!(
        observed
            .live_freeze_link(observed.track_id(0).unwrap())
            .is_none()
    );
    assert_eq!(std::fs::read(&foreign).unwrap(), LEGACY_LINKS);

    std::fs::remove_file(&sidecar).unwrap();
    std::fs::write(&sidecar, br#"[{"Source":0,"Frozen":1,"Revision":8}]"#).unwrap();
    let destination = root.path().join("rejected.nota");
    assert!(ndms_storage::save_as(&original, &destination).is_err());
    assert!(!destination.exists());
    assert_eq!(
        freeze_sidecar_at(&path),
        json!([{"Source": 0, "Frozen": 1, "Revision": 8}])
    );
}

#[test]
fn legacy_live_freeze_save_cannot_activate_stale_links() {
    let root = tempfile::tempdir().unwrap();
    let path = legacy_live_freeze_project(root.path(), LEGACY_LINKS);
    let manifest_path = path.join("project.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest["tracks"][1]["name"] = json!("Other (frozen)");
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let mut s = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert!(s.live_freeze_link(s.track_id(0).unwrap()).is_none());
    assert!(
        s.document()
            .warnings()
            .iter()
            .any(|w| w.contains("freeze-links.json"))
    );
    s.apply(
        s.stamp(),
        &[Command::RenameTrack {
            track: s.track_id(1).unwrap(),
            name: "Source (frozen)".into(),
        }],
    )
    .unwrap();

    let destination = root.path().join("would-activate.nota");
    assert!(matches!(
        ndms_storage::save_as(s.document(), &destination),
        Err(ndms_storage::SaveError::Metadata(name)) if name == "freeze-links.json"
    ));
    assert!(!destination.exists());
    assert_eq!(
        std::fs::read(path.join("freeze-links.json")).unwrap(),
        LEGACY_LINKS
    );
}

#[test]
fn legacy_live_freeze_accepts_moved_and_split_bounce_with_unique_names() {
    let root = tempfile::tempdir().unwrap();
    let sidecar = br#"[{"Source":0,"Frozen":4,"Revision":7}]"#;
    let path = legacy_live_freeze_project(root.path(), sidecar);
    let manifest_path = path.join("project.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks.swap(1, 4);
    let sample = tracks[4]["audioClips"][0]["sample"].clone();
    tracks[4]["audioClips"] = json!([
        {"sample": sample, "startBeat": 2.0, "sourceOffsetFrames": 0, "lengthFrames": 240},
        {"sample": sample, "startBeat": 2.01, "sourceOffsetFrames": 240, "lengthFrames": 240}
    ]);
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let link = session
        .live_freeze_link(session.track_id(0).unwrap())
        .unwrap();
    assert_eq!(link.bounce, session.track_id(4).unwrap());
    assert_eq!(
        session.document().manifest()["tracks"][4]["audioClips"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!session.is_dirty());

    manifest["tracks"][1]["name"] = json!("Source (frozen)");
    manifest["tracks"][1]["audioClips"] = manifest["tracks"][4]["audioClips"].clone();
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let ambiguous = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert!(
        ambiguous
            .live_freeze_link(ambiguous.track_id(0).unwrap())
            .is_none()
    );
    let retained = root.path().join("ambiguous.nota");
    ndms_storage::save_as(ambiguous.document(), &retained).unwrap();
    assert_eq!(
        std::fs::read(retained.join("freeze-links.json")).unwrap(),
        sidecar
    );
}

fn legacy_live_freeze_with_external_mix(
    root: &std::path::Path,
) -> (std::path::PathBuf, serde_json::Value) {
    use ndms_session::live_freeze::Edit;

    let path = legacy_live_freeze_project(root, LEGACY_LINKS);
    let mut s = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let source = s.track_id(0).unwrap();
    edit_bounce(&mut s, source, Edit::Begin);
    s.apply(
        s.stamp(),
        &[
            Command::SetMute {
                track: source,
                value: true,
            },
            Command::SetMute {
                track: source,
                value: false,
            },
        ],
    )
    .unwrap();
    let edited = root.join("editing.nota");
    ndms_storage::save_as(s.document(), &edited).unwrap();

    let path = edited.join("project.json");
    let mut raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(raw["tracks"][1]["mute"], false);
    raw["tracks"][1]["mute"] = true.into();
    std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
    (edited, raw)
}

#[test]
fn legacy_live_freeze_keeps_external_mix_changes_when_the_saved_edit_differs() {
    use ndms_session::live_freeze::Edit;

    let root = tempfile::tempdir().unwrap();
    let (edited, mut raw) = legacy_live_freeze_with_external_mix(root.path());
    raw["tracks"][0]["futureFreezeData"] = json!({"keep": "unrecognized"});
    std::fs::write(
        edited.join("project.json"),
        serde_json::to_vec(&raw).unwrap(),
    )
    .unwrap();

    let mut reopened = ProjectSession::new(ProjectDocument::open(&edited).unwrap());
    assert!(
        !reopened
            .live_freeze_link(reopened.track_id(0).unwrap())
            .unwrap()
            .editing
    );
    assert_eq!(reopened.document().manifest()["tracks"][1]["mute"], true);
    let retained = root.path().join("retained.nota");
    ndms_storage::save_as(reopened.document(), &retained).unwrap();
    let copy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(retained.join("project.json")).unwrap()).unwrap();
    assert_eq!(
        copy["tracks"][0]["futureFreezeData"],
        raw["tracks"][0]["futureFreezeData"]
    );
    let source = reopened.track_id(0).unwrap();
    edit_bounce(&mut reopened, source, Edit::Begin);
    reopened
        .apply(
            reopened.stamp(),
            &[Command::SetCue {
                track: source,
                value: true,
            }],
        )
        .unwrap();
    let saved =
        ndms_storage::save_as(reopened.document(), &root.path().join("re-edit.nota")).unwrap();
    let edited_again = ProjectSession::new(saved);
    assert!(
        edited_again
            .live_freeze_link(edited_again.track_id(0).unwrap())
            .unwrap()
            .editing
    );
    assert_eq!(edited_again.document().manifest()["tracks"][0]["cue"], true);
    let discarded = json!([raw["tracks"][0]["liveFreezeSavedEdit"]]);
    assert_eq!(copy["liveFreezeDiscardedEdits"], discarded);
    assert_eq!(
        edited_again.document().manifest()["liveFreezeDiscardedEdits"],
        discarded
    );
}

#[test]
fn legacy_live_freeze_unknown_edit_payload_stays_with_its_owner() {
    assert_unknown_edit_payload_owner(None);
}

#[test]
fn legacy_live_freeze_unknown_mix_fields_stay_with_their_owner() {
    assert_unknown_edit_payload_owner(Some("source"));
    assert_unknown_edit_payload_owner(Some("bounce"));
}

fn assert_unknown_edit_payload_owner(unknown_map: Option<&str>) {
    let root = tempfile::tempdir().unwrap();
    let (edited, mut raw) = legacy_live_freeze_with_external_mix(root.path());
    let payload = &mut raw["tracks"][0]["liveFreezeSavedEdit"];
    let unknown_field = match unknown_map {
        Some(map) => &mut payload[map],
        None => &mut *payload,
    };
    unknown_field["futureMix"] = json!(true);
    let expected = payload.clone();
    std::fs::write(
        edited.join("project.json"),
        serde_json::to_vec(&raw).unwrap(),
    )
    .unwrap();

    let mut reopened = ProjectSession::new(ProjectDocument::open(&edited).unwrap());
    let owner = reopened.track_id(0).unwrap();
    assert!(!reopened.live_freeze_link(owner).unwrap().editing);
    assert_eq!(
        reopened.document().manifest()["tracks"][0]["liveFreezeSavedEdit"],
        expected,
        "opaque payload on open for {unknown_map:?}"
    );
    reopened
        .apply(
            reopened.stamp(),
            &[Command::MoveTrack {
                track: owner,
                index: 4,
            }],
        )
        .unwrap();

    let destination = root.path().join("moved.nota");
    let saved = ndms_storage::save_as(reopened.document(), &destination).unwrap();
    let tracks = saved.manifest()["tracks"].as_array().unwrap();
    assert!(
        tracks[..4]
            .iter()
            .all(|track| track.get("liveFreezeSavedEdit").is_none())
    );
    assert_eq!(tracks[4]["name"], "Source");
    assert_eq!(tracks[4]["liveFreezeSavedEdit"], expected);
    assert!(saved.manifest().get("liveFreezeDiscardedEdits").is_none());
}

#[test]
fn legacy_live_freeze_reverting_external_mix_stays_frozen_on_save() {
    let root = tempfile::tempdir().unwrap();
    let (edited, _) = legacy_live_freeze_with_external_mix(root.path());
    let mut reopened = ProjectSession::new(ProjectDocument::open(&edited).unwrap());
    reopened
        .apply(
            reopened.stamp(),
            &[Command::SetMute {
                track: reopened.track_id(1).unwrap(),
                value: false,
            }],
        )
        .unwrap();

    let saved =
        ndms_storage::save_as(reopened.document(), &root.path().join("reverted.nota")).unwrap();
    let saved = ProjectSession::new(saved);
    assert!(
        !saved
            .live_freeze_link(saved.track_id(0).unwrap())
            .unwrap()
            .editing
    );
    assert_eq!(saved.document().manifest()["tracks"][1]["mute"], false);
}

#[test]
fn legacy_live_freeze_flatten_after_external_mix_keeps_discarded_snapshot() {
    use ndms_session::live_freeze::Edit;

    let root = tempfile::tempdir().unwrap();
    let (edited, raw) = legacy_live_freeze_with_external_mix(root.path());
    let mut reopened = ProjectSession::new(ProjectDocument::open(&edited).unwrap());
    let source = reopened.track_id(0).unwrap();
    edit_bounce(&mut reopened, source, Edit::FlattenLink);

    let destination = root.path().join("flattened.nota");
    let saved = ndms_storage::save_as(reopened.document(), &destination).unwrap();
    assert!(!destination.join("freeze-links.json").exists());
    assert_eq!(saved.manifest()["tracks"][0]["type"], 0);
    assert_eq!(saved.manifest()["tracks"][0]["mute"], true);
    assert_eq!(
        saved.manifest()["liveFreezeDiscardedEdits"],
        json!([raw["tracks"][0]["liveFreezeSavedEdit"]])
    );
}

#[test]
fn legacy_live_freeze_shared_strip_does_not_bind_a_stale_pair() {
    let root = tempfile::tempdir().unwrap();
    let path = legacy_live_freeze_project(root.path(), LEGACY_LINKS);
    let manifest_path = path.join("project.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    let mut actual_source = tracks[0].clone();
    let mut actual_bounce = tracks[1].clone();
    actual_source["pan"] = json!(-0.25);
    actual_bounce["pan"] = json!(-0.25);
    tracks[0]["name"] = json!("Guide");
    tracks[0]["pan"] = json!(0.25);
    tracks[1]["name"] = json!("Room tone");
    tracks.extend([actual_source, actual_bounce]);
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert!(
        reopened
            .live_freeze_link(reopened.track_id(0).unwrap())
            .is_none()
    );
    assert!(
        reopened
            .live_freeze_link(reopened.track_id(1).unwrap())
            .is_none()
    );
    let destination = root.path().join("stale.nota");
    let saved = ndms_storage::save_as(reopened.document(), &destination).unwrap();
    assert_eq!(saved.manifest()["tracks"][0]["mute"], true);
    assert!(
        saved.manifest()["tracks"][0]
            .get("liveFreezeSource")
            .is_none()
    );
    assert_eq!(
        std::fs::read(destination.join("freeze-links.json")).unwrap(),
        LEGACY_LINKS
    );
}

#[test]
fn f1858_bounce_overwrites_only_the_covered_audio_in_one_undoable_edit() {
    let pcm = |document: &ProjectDocument| {
        Renderer::prepare(document, 48000)
            .unwrap()
            .render(4800, 37)
            .unwrap()
            .frames
    };
    let mut s = session();
    let source = s.track_id(0).unwrap();
    let target = s.track_id(1).unwrap();
    let signal = |frames, value| {
        ndms_project::PreparedAudio::stage(
            std::sync::Arc::new(Audio {
                sample_rate: 48000,
                frames: vec![value; frames],
            }),
            2,
        )
        .unwrap()
    };
    let old = s
        .command_snapshot()
        .preview_bounced_audio(source, target, 0., signal(4800, [0.125; 2]))
        .unwrap();
    s.commit_preview(old).unwrap();
    let before = s.document().manifest().clone();
    let original = pcm(s.document());
    let new = s
        .command_snapshot()
        .preview_bounced_audio(source, target, 1200. / 24000., signal(2400, [0.5, -0.25]))
        .unwrap();
    assert_eq!(s.document().manifest(), &before);
    s.commit_preview(new).unwrap();
    let after = s.document().manifest();
    assert_eq!(after["tracks"][0], before["tracks"][0]);
    let clips = after["tracks"][1]["audioClips"].as_array().unwrap();
    assert_eq!(clips.len(), 3);
    assert_eq!(clips[2]["name"], "Left");
    assert_eq!(clips[2]["lengthFrames"], 2400);
    assert_eq!(clips[0]["lengthFrames"], 1200);
    assert_eq!(clips[1]["sourceOffsetFrames"].as_f64(), Some(3600.));
    assert_eq!(clips[1]["lengthFrames"], 1200);
    let output = pcm(s.document());
    assert_eq!(original[..1200 - 144], output[..1200 - 144]);
    assert_eq!(original[3600 + 144..], output[3600 + 144..]);
    assert!(
        output[1200 + 144..3600 - 144]
            .iter()
            .all(|frame| frame[0] > 0.2 && frame[1] < -0.1)
    );
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Bounced.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    assert_eq!(pcm(&ProjectDocument::open(&path).unwrap()), output);
    s.undo(s.stamp()).unwrap();
    assert_eq!(s.document().manifest(), &before);
    assert_eq!(pcm(s.document()), original);
    s.redo(s.stamp()).unwrap();
    assert_eq!(pcm(s.document()), output);
}

#[test]
fn f1858_stale_paste_or_frozen_target_keeps_the_original_audio() {
    let mut s = session();
    let source = s.track_id(0).unwrap();
    let target = s.track_id(1).unwrap();
    let asset = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(Audio {
            sample_rate: 48000,
            frames: vec![[0.25; 2]; 480],
        }),
        2,
    )
    .unwrap();
    let delayed = s
        .command_snapshot()
        .preview_bounced_audio(source, target, 0., asset.clone())
        .unwrap();
    s.apply(s.stamp(), &[freeze(&s, 1, [0.125; 2])]).unwrap();
    let before = s.document().manifest().clone();
    let stamp = s.stamp();
    assert!(s.commit_preview(delayed).is_err());
    assert!(
        s.command_snapshot()
            .preview_bounced_audio(source, target, 0., asset.clone())
            .is_err()
    );
    assert!(
        s.command_snapshot()
            .preview_bounced_audio(source, s.track_id(2).unwrap(), 0., asset.clone())
            .is_err()
    );
    assert!(s.document().prepared_audio(asset.path()).is_none());
    assert_eq!(s.document().manifest(), &before);
    assert_eq!(s.stamp(), stamp);
}
