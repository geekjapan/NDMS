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
