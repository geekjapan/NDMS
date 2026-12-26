// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::Renderer;
use ndms_mcp::{HostAction, HostRequest, HostRequestError, MosaicImportFormat, MosaicImportGrant};
use ndms_media::Audio;
use std::fs::{self, File};
use std::path::Path;

#[path = "../support/synthetic_sf2.rs"]
mod soundfont_fixture;
use soundfont_fixture::synthetic_sf2;

const SF2: &str = "ndms-mosaic:test-sf2";
const SFZ: &str = "ndms-mosaic:test-sfz";

fn grants() -> [MosaicImportGrant; 2] {
    [
        MosaicImportGrant {
            format: MosaicImportFormat::Sf2,
            reference: SF2.into(),
        },
        MosaicImportGrant {
            format: MosaicImportFormat::Sfz,
            reference: SFZ.into(),
        },
    ]
}

fn reviewed(
    server: &mut McpServer,
    session: &mut ProjectSession,
    tool: &str,
    arguments: Value,
    mut review: impl FnMut(&mut ProjectSession, HostRequest),
) -> Value {
    let client = Client(server.local_addr());
    server.poll(session);
    thread::scope(|scope| {
        let request = scope.spawn(move || client.tool(tool, arguments, None));
        let deadline = Instant::now() + TIMEOUT;
        while !request.is_finished() && Instant::now() < deadline {
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                &mut review,
            );
            thread::sleep(Duration::from_millis(1));
        }
        request.join().unwrap()
    })
}

fn fixture_session() -> ProjectSession {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"name":"Import fixture","instrument":{"kind":17},"midiClips":[{
                "startBeat":0,"lengthBeats":1,
                "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
            }]}, {"type":0,"name":"Not Mosaic"}]
        }))
        .unwrap();
    ProjectSession::new(document)
}

fn assert_plays(session: &ProjectSession) {
    let audio = Renderer::prepare(session.document(), 48_000)
        .unwrap()
        .render(2400, 120)
        .unwrap();
    assert!(
        audio
            .frames
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 0.001)
    );
}

#[test]
fn mosaic_import_requires_explicit_grants_and_installs_both_formats() {
    let mut session = fixture_session();
    let track = session.track_id(0).unwrap();
    let audio_track = session.track_id(1).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let listed = || client.request("tools/list", json!({})).to_string();
    assert!(!listed().contains("import_sf2"));
    assert!(!listed().contains("import_sfz"));
    assert!(
        server
            .set_mosaic_import_publication(
                session.stamp(),
                &[MosaicImportGrant {
                    format: MosaicImportFormat::Sf2,
                    reference: "/tmp/private.sf2".into()
                }]
            )
            .is_err()
    );
    server
        .set_mosaic_import_publication(session.stamp(), &grants()[..1])
        .unwrap();
    assert!(listed().contains("import_sf2"));
    assert!(!listed().contains("import_sfz"));
    server
        .set_mosaic_import_publication(session.stamp(), &grants())
        .unwrap();
    assert!(listed().contains("import_sfz"));
    assert!(!listed().contains("ndms-mosaic:test"));
    server.poll(&mut session);
    for path in ["/tmp/private.sf2", "ndms-mosaic:unknown", SFZ] {
        let denied = client.tool("import_sf2", json!({"path":path}), None);
        assert_eq!(denied["result"]["isError"], true);
        assert!(!denied.to_string().contains(path));
    }
    let before = session.stamp();
    let denied = reviewed(
        &mut server,
        &mut session,
        "import_sf2",
        json!({"path":SF2}),
        |owner, request| {
            request.finish(Err(HostRequestError::Denied), owner.stamp());
        },
    );
    assert_eq!(denied["result"]["isError"], true);
    let wrong_destination = reviewed(
        &mut server,
        &mut session,
        "import_sf2",
        json!({"path":SF2,"trackId":audio_track}),
        |owner, request| {
            assert!(matches!(
                request.prepare_mosaic_import(owner),
                Err(HostRequestError::Failed)
            ));
        },
    );
    assert_eq!(wrong_destination["result"]["isError"], true);
    assert_eq!(session.stamp(), before);

    let folder = tempfile::tempdir().unwrap();
    let sf2 = folder.path().join("private-input.sf2");
    fs::write(&sf2, synthetic_sf2()).unwrap();
    let sf2_reply = reviewed(
        &mut server,
        &mut session,
        "import_sf2",
        json!({"path":SF2,"trackId":track,"preset":"0:5"}),
        |owner, request| {
            let HostAction::MosaicImport(action) = request.action() else {
                panic!("Expected the Mosaic import host request");
            };
            assert_eq!(action.reference, SF2);
            let prepared = request
                .prepare_mosaic_import(owner)
                .unwrap()
                .prepare(File::open(&sf2).unwrap(), |_| unreachable!(), || false)
                .unwrap();
            assert_eq!(owner.stamp(), before);
            prepared.commit(owner).unwrap();
        },
    );
    assert_eq!(
        result(&sf2_reply),
        json!({
            "trackId":track,"summary":"Imported 1 zone","preset":"000:005 Synthetic",
            "imported":1,"skipped":0,"groups":1,"samples":1,"presets":["000:005 Synthetic"],"ignored":[]
        })
    );
    assert!(!sf2_reply.to_string().contains("private-input"));
    assert_plays(&session);
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"].is_null());
    session.redo(session.stamp()).unwrap();
    assert_plays(&session);

    let sfz = folder.path().join("private-input.sfz");
    let wav = write_sfz(folder.path(), &sfz);
    let sfz_reply = reviewed(
        &mut server,
        &mut session,
        "import_sfz",
        json!({"path":SFZ,"trackId":track,"controllers":"cC110 = 64"}),
        |owner, request| {
            request
                .prepare_mosaic_import(owner)
                .unwrap()
                .prepare(
                    File::open(&sfz).unwrap(),
                    |name| match name {
                        "maps.inc" => File::open(folder.path().join("maps.inc")).map(Some),
                        "private-sample.wav" => File::open(&wav).map(Some),
                        _ => panic!("Unexpected dependency requested"),
                    },
                    || false,
                )
                .unwrap()
                .commit(owner)
                .unwrap();
        },
    );
    assert_eq!(
        result(&sfz_reply),
        json!({
            "trackId":track,"summary":"Imported 1 zone","regions":2,"imported":1,
            "groups":1,"includes":1,"missing":0,"ignored":[],"controllers":["cc110=64 Articulation"]
        })
    );
    assert!(!sfz_reply.to_string().contains("private-"));
    assert_plays(&session);

    let fallback = reviewed(
        &mut server,
        &mut session,
        "import_sfz",
        json!({"path":SFZ,"trackId":audio_track,"controllers":"110=64"}),
        |owner, request| {
            request
                .prepare_mosaic_import(owner)
                .unwrap()
                .prepare(
                    File::open(&sfz).unwrap(),
                    |name| match name {
                        "maps.inc" => File::open(folder.path().join("maps.inc")).map(Some),
                        "private-sample.wav" => File::open(&wav).map(Some),
                        _ => unreachable!(),
                    },
                    || false,
                )
                .unwrap()
                .commit(owner)
                .unwrap();
        },
    );
    let new_track = session.track_id(2).unwrap();
    assert!(session.is_mosaic_track(new_track));
    assert_eq!(result(&fallback)["trackId"], json!(new_track));
    session.undo(session.stamp()).unwrap();
    assert!(session.track_id(2).is_none());

    let mut next = fixture_session();
    server.poll(&mut next);
    assert!(!listed().contains("import_sf2"));
    assert!(!listed().contains("import_sfz"));
}

#[test]
fn mosaic_import_rejects_missing_invalid_stale_and_revoked_inputs() {
    let mut session = fixture_session();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("instruments").unwrap()).unwrap();
    let client = Client(server.local_addr());
    let grant = &grants()[1..];
    server
        .set_mosaic_import_publication(session.stamp(), grant)
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    let sfz = folder.path().join("private-input.sfz");
    let wav = write_sfz(folder.path(), &sfz);
    let before = session.stamp();
    let args = json!({"path":SFZ, "controllers":"110=64"});
    for text in [
        "#include \"outside.inc\"\n<region> sample=private-sample.wav",
        "<region> sample=unselected.wav",
        "<region> sample=../../private-sample.wav",
        "<region> sample=*sine",
    ] {
        fs::write(&sfz, text).unwrap();
        let reply = reviewed(
            &mut server,
            &mut session,
            "import_sfz",
            args.clone(),
            |owner, request| {
                assert!(matches!(
                    request.prepare_mosaic_import(owner).unwrap().prepare(
                        File::open(&sfz).unwrap(),
                        |_| Ok(None),
                        || false
                    ),
                    Err(HostRequestError::Failed)
                ));
            },
        );
        assert_eq!(reply["result"]["isError"], true);
        assert!(!reply.to_string().contains("private-sample"));
    }
    fs::write(&sfz, "<region> sample=private-sample.wav key=60").unwrap();
    let mut staged = None;
    thread::scope(|scope| {
        let call = scope.spawn(|| client.tool("import_sfz", args.clone(), None));
        let deadline = Instant::now() + TIMEOUT;
        while staged.is_none() && Instant::now() < deadline {
            server.poll_with_host_requests(
                &mut session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |owner, request| {
                    staged = Some(
                        request
                            .prepare_mosaic_import(owner)
                            .unwrap()
                            .prepare(
                                File::open(&sfz).unwrap(),
                                |_| File::open(&wav).map(Some),
                                || false,
                            )
                            .unwrap(),
                    );
                },
            );
            thread::sleep(Duration::from_millis(1));
        }
        server.set_mosaic_import_publication(before, &[]).unwrap();
        assert!(matches!(
            staged.take().unwrap().commit(&mut session),
            Err(HostRequestError::Disconnected)
        ));
        let response = call.join().unwrap();
        assert!(response["result"]["isError"] == true || response["error"].is_object());
    });
    assert_eq!(session.stamp(), before);
    server.set_mosaic_import_publication(before, grant).unwrap();
    let stale = reviewed(
        &mut server,
        &mut session,
        "import_sfz",
        args,
        |owner, request| {
            let staged = request
                .prepare_mosaic_import(owner)
                .unwrap()
                .prepare(
                    File::open(&sfz).unwrap(),
                    |_| File::open(&wav).map(Some),
                    || false,
                )
                .unwrap();
            owner
                .apply(
                    owner.stamp(),
                    &[Command::CreateTrack {
                        name: "Intervening edit".into(),
                        kind: TrackKind::Audio,
                    }],
                )
                .unwrap();
            assert!(matches!(
                staged.commit(owner),
                Err(HostRequestError::Disconnected)
            ));
        },
    );
    assert_eq!(stale["result"]["isError"], true);
    assert_eq!(
        session.document().manifest()["tracks"][2]["name"],
        "Intervening edit"
    );
    assert!(session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"].is_null());
}

fn write_sfz(root: &Path, source: &Path) -> std::path::PathBuf {
    fs::write(source,
        "<control> label_cc110=Articulation\n#include \"maps.inc\"\n<region> sample=unapproved.wav locc110=80"
    ).unwrap();
    fs::write(
        root.join("maps.inc"),
        "<region> sample=private-sample.wav key=60 locc110=64 hicc110=64",
    )
    .unwrap();
    let wav = root.join("private-sample.wav");
    Audio {
        sample_rate: 48_000,
        frames: (0..4800)
            .map(|i| [((i % 96) as f32 - 48.0) * 0.005; 2])
            .collect(),
    }
    .write_wav_with_channels(&wav, 1)
    .unwrap();
    wav
}
