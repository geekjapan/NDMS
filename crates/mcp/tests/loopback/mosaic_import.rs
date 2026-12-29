// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::Renderer;
use ndms_mcp::{
    HostAction, HostRequest, HostRequestError, MosaicImportFormat, MosaicImportGrant,
    MosaicImportOptions, prepare_local_mosaic_import, prepare_script_mosaic_import,
};
use ndms_media::Audio;
use ndms_session::{DeviceKind, MosaicEdit, MosaicZoneEdit};
use std::cell::Cell;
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
    let args = json!({"device":{"track":track,"chain":"instrument"}});
    owner(&mut server, &mut session, |client| {
        let state = client.tool("get_device_state", args, None);
        // MosaicTools.cs:92 names the preset too.
        assert_eq!(result(&state)["readouts"]["preset"], "000:005 Synthetic");
        assert!(!state.to_string().contains("private-input"));
    });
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

#[test]
fn script_mosaic_import_stages_both_formats_for_one_undoable_batch() {
    let folder = tempfile::tempdir().unwrap();
    let sf2 = folder.path().join("private-input.sf2");
    fs::write(&sf2, synthetic_sf2()).unwrap();
    let sfz = folder.path().join("private-input.sfz");
    let wav = write_sfz(folder.path(), &sfz);
    let include = folder.path().join("maps.inc");
    fs::write(
        &include,
        "<group> group_label=PrivateGroup <region> sample=private-sample.wav key=60 \
         locc110=64 hicc110=64 locc9=19 hicc9=19 ampeg_sustain=25 private_opcode=private-value",
    )
    .unwrap();

    for (path, options, expected_report) in [
        (
            &sf2,
            MosaicImportOptions::Sf2("Synthetic".into()),
            json!({"summary":"Imported 1 zone", "imported":1, "groups":1,
                "samples":1, "skipped":0, "ignoredFamilies":0,
                "preset":"000:005", "presets":["000:005"]}),
        ),
        (
            &sfz,
            MosaicImportOptions::Sfz("110=64,c9=19".into()),
            json!({"summary":"Imported 1 zone", "imported":1, "groups":1,
                "samples":1, "regions":2, "includes":1, "missing":0, "ignoredFamilies":1,
                "controllers":["cc9=19", "cc110=64"]}),
        ),
    ] {
        let open = |name: &str| match name {
            "maps.inc" => File::open(&include).map(Some),
            "private-sample.wav" => File::open(&wav).map(Some),
            _ => panic!("Unexpected dependency requested"),
        };
        let mut session = fixture_session();
        let track = session.track_id(0).unwrap();
        let before = session.stamp();
        let (preset, report) =
            prepare_script_mosaic_import(&options, File::open(path).unwrap(), open, || false)
                .unwrap();
        assert_eq!(report, expected_report);
        match options {
            MosaicImportOptions::Sf2(_) => {
                assert!(preset.parameter_overrides().contains(&("filtertype", 0.0)));
            }
            MosaicImportOptions::Sfz(_) => {
                assert!(preset.parameter_overrides().is_empty());
                let (desktop, _) = ndms_mcp::prepare_desktop_mosaic_preset(
                    &options,
                    File::open(path).unwrap(),
                    open,
                    || false,
                )
                .unwrap();
                assert!(desktop.parameter_overrides().contains(&("sustain", 0.25)));
            }
        }
        let mut snapshot = preset.script_snapshot().unwrap();
        assert!(snapshot.contains("file x\n"));
        assert!(snapshot.contains("root=60"));
        for private in [
            "Synthetic",
            "Instrument",
            "Articulation",
            "PrivateGroup",
            "private",
            "bundleSample",
        ] {
            assert!(!snapshot.contains(private));
        }
        let edit = MosaicEdit::Zone {
            index: 0,
            changes: Some(MosaicZoneEdit {
                root: Some(64),
                ..MosaicZoneEdit::default()
            }),
        };
        edit.stage_script(&mut snapshot).unwrap();
        assert!(snapshot.contains("root=64"));
        assert!(session.mosaic_zone_layout(track).unwrap().is_empty());
        assert!(!session.can_undo());
        let committed = session
            .apply(
                before,
                &[
                    Command::LoadFactoryMosaicPreset {
                        track,
                        chain: None,
                        preset,
                    },
                    Command::EditMosaic { track, edit },
                ],
            )
            .unwrap();
        assert_eq!(committed.revision, before.revision + 1);
        assert_eq!(session.mosaic_zone_layout(track).unwrap()[0].root, 64);
        assert_eq!(
            session.script_mosaic_snapshot(track, 128 * 1024).unwrap(),
            snapshot
        );
        assert_plays(&session);
        session.undo(committed).unwrap();
        assert!(session.mosaic_zone_layout(track).unwrap().is_empty());
        assert!(!session.can_undo());
        assert!(
            session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"].is_null()
        );
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.mosaic_zone_layout(track).unwrap()[0].root, 64);
        assert_plays(&session);

        if matches!(options, MosaicImportOptions::Sfz(_)) {
            let sustain = ndms_instruments::REGISTRATIONS
                .iter()
                .find(|registration| registration.kind == 17)
                .unwrap()
                .parameters
                .iter()
                .position(|parameter| parameter.id == "sustain")
                .unwrap();
            let read_sustain = |owner: &ProjectSession| {
                let doc = owner.document();
                DeviceKind::Instrument
                    .builtin_parameter_values(doc, &doc.manifest()["tracks"][0]["instrument"])
                    .unwrap()[sustain]
            };
            assert_ne!(read_sustain(&session), 0.25);
            let target = session
                .prepare_mosaic_program(session.stamp(), Some(track))
                .unwrap();
            let local = prepare_local_mosaic_import(
                target,
                &options,
                File::open(path).unwrap(),
                open,
                || false,
            )
            .unwrap();
            assert_eq!(local.summary(), "Imported 1 zone; ignored: private_opcode");
            local.commit(&mut session).unwrap();
            assert_eq!(read_sustain(&session), 0.25);
        }
    }
}

#[test]
fn script_mosaic_import_cancels_during_dependency_resolution() {
    let folder = tempfile::tempdir().unwrap();
    let sf2 = folder.path().join("private-input.sf2");
    fs::write(&sf2, synthetic_sf2()).unwrap();
    let cancelled_sf2 = prepare_script_mosaic_import(
        &MosaicImportOptions::Sf2("0:5".into()),
        File::open(&sf2).unwrap(),
        |_| unreachable!(),
        || true,
    );
    assert_eq!(cancelled_sf2.unwrap_err(), "The import is no longer active");

    let sfz = folder.path().join("private-input.sfz");
    write_sfz(folder.path(), &sfz);
    let options = MosaicImportOptions::Sfz("110=64".into());
    let stop = Cell::new(false);
    let result = prepare_script_mosaic_import(
        &options,
        File::open(&sfz).unwrap(),
        |name| {
            assert_eq!(name, "maps.inc");
            assert!(!stop.replace(true));
            File::open(folder.path().join(name)).map(Some)
        },
        || stop.get(),
    );
    assert_eq!(result.unwrap_err(), "The import is no longer active");
    let missing =
        prepare_script_mosaic_import(&options, File::open(&sfz).unwrap(), |_| Ok(None), || false);
    assert_eq!(
        missing.unwrap_err(),
        "Select every SFZ include referenced by the instrument"
    );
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

#[test]
fn mosaic_imports_and_relinks_a_soundfont_over_128_mib() {
    let folder = tempfile::tempdir().unwrap();
    let small = folder.path().join("small.sf2");
    let large = folder.path().join("large.sf2");
    let mut font = synthetic_sf2();
    fs::write(&small, &font).unwrap();
    // Other presets' audio, which this one never reads. The file stays sparse.
    let unused = 129 * 1024 * 1024_u32;
    font.extend(b"JUNK");
    font.extend(unused.to_le_bytes());
    let length = font.len() as u32 + unused;
    font[4..8].copy_from_slice(&(length - 8).to_le_bytes());
    fs::write(&large, &font).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&large).unwrap();
    file.set_len(length.into()).unwrap();

    let options = MosaicImportOptions::Sf2("0:5".into());
    let [expected, imported] = [&small, &large].map(|path| {
        let source = File::open(path).unwrap();
        let (preset, report) =
            prepare_script_mosaic_import(&options, source, |_| unreachable!(), || false).unwrap();
        (preset.script_snapshot().unwrap(), report)
    });
    assert_eq!(imported, expected);

    let linked =
        "mosaic 1\nsource sf2 large.sf2 0:5\nfile large.sf2 sf2=0\ngroup name=A\nzone f=0 g=0\n";
    let layout = ndms_instruments::MosaicLayout::read(linked).unwrap();
    let copied = layout.copy_soundfont_samples(&large, File::open(&large).unwrap(), || false);
    assert_eq!(copied.unwrap().len(), 1);
}

/// Import on a worker, install on Track 1 and return the report.
fn install_sfz(
    session: &mut ProjectSession,
    source: &Path,
    open: impl FnMut(&str) -> std::io::Result<Option<File>>,
) -> Value {
    let options = MosaicImportOptions::Sfz(String::new());
    let (preset, report) =
        prepare_script_mosaic_import(&options, File::open(source).unwrap(), open, || false)
            .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::LoadFactoryMosaicPreset {
                track,
                chain: None,
                preset,
            }],
        )
        .unwrap();
    report
}

#[test]
fn sfz_import_plays_flac_and_mp3_and_counts_what_it_cannot_read() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let sfz = root.join("Mixed.sfz");
    let wav = fs::read(write_sfz(root, &sfz)).unwrap();
    let flac = include_bytes!("../../../import/tests/fixtures/impulses.flac");
    let mp3 = include_bytes!("../../../import/tests/fixtures/impulses.mp3");
    fs::write(root.join("a.flac"), flac).unwrap();
    fs::write(root.join("b.mp3"), mp3).unwrap();
    fs::write(root.join("cut.wav"), &wav[..wav.len() / 2]).unwrap();
    fs::write(root.join("broken.wav"), b"not audio").unwrap();
    fs::write(
        &sfz,
        b"#include \"absent.inc\"\n<region> sample=lost.wav key=59\n\
         <region> sample=a.flac key=61\n<region> sample=broken.wav key=62\n\
         <region> sample=b.mp3 key=63\n<region> sample=lost.wav key=64\n\
         <region> sample=cut.wav key=60\n// Gr\xf6\xdfe",
    )
    .unwrap();
    let mut asked = Vec::new();
    let mut session = fixture_session();
    let report = install_sfz(&mut session, &sfz, |name| {
        asked.push(name.to_owned());
        let path = root.join(name);
        path.is_file().then(|| File::open(path)).transpose()
    });
    // SfzImporter.cs 180 adds one for each region whose file is not there.
    assert_eq!(
        report,
        json!({"summary":"Imported 3 zones; 3 missing", "imported":3, "groups":1, "samples":3,
            "regions":6, "includes":1, "missing":3, "missingIncludes":1, "ignoredFamilies":0,
            "controllers":[]})
    );
    assert_eq!(
        asked,
        [
            "absent.inc",
            "lost.wav",
            "a.flac",
            "broken.wav",
            "b.mp3",
            "cut.wav"
        ]
    );
    let track = session.track_id(0).unwrap();
    let zones = session.mosaic_zone_layout(track).unwrap();
    assert_eq!(
        zones.iter().map(|z| (z.file, z.root)).collect::<Vec<_>>(),
        [(0, 61), (1, 63), (2, 60)]
    );
    assert_plays(&session);

    let samples = &session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"];
    let frames: Vec<_> = samples
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let path = Path::new(row["sample"].as_str().unwrap());
            Audio::read(path).unwrap().frames.len()
        })
        .collect();
    // The cut file keeps its whole mono float frames, as in AudioImport.cpp 147-192.
    assert_eq!([frames[0], frames[2]], [5000, (wav.len() / 2 - 44) / 4]);
}

#[test]
fn device_state_counts_an_imported_sample_that_no_longer_reads() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let sfz = root.join("Pair.sfz");
    for name in ["a.wav", "b.wav"] {
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 131_072],
        }
        .write_wav_with_channels(&root.join(name), 2)
        .unwrap();
    }
    fs::write(
        &sfz,
        "<region> sample=a.wav key=60\n<region> sample=b.wav key=61",
    )
    .unwrap();
    let mut session = fixture_session();
    install_sfz(&mut session, &sfz, |name| {
        File::open(root.join(name)).map(Some)
    });
    let track = session.track_id(0).unwrap();
    let samples = &session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"];
    let second = Path::new(samples[1]["sample"].as_str().unwrap()).to_owned();
    let mut server = McpServer::start(0).unwrap();
    for (missing, megabytes) in [(0, 2.0), (1, 1.0)] {
        if missing == 1 {
            fs::write(&second, "not audio").unwrap();
        }
        owner(&mut server, &mut session, |client| {
            let device = json!({"track":track,"chain":"instrument"});
            let state = client.tool("get_device_state", json!({ "device": device }), None);
            let readouts = &result(&state)["readouts"];
            assert_eq!(readouts["files"], 2);
            assert_eq!(readouts["missingFiles"], missing);
            assert_eq!(readouts["ramMb"], megabytes);
        });
    }
}

#[test]
fn sfz_import_streams_more_than_128_mib_and_16_mi_frames() {
    const FRAMES: usize = 17_000_000;
    let folder = tempfile::tempdir().unwrap();
    let sfz = folder.path().join("Large.sfz");
    let path = folder.path().join("large.wav");
    let head = Audio {
        sample_rate: 48_000,
        frames: (0..4800)
            .map(|i| [((i % 96) as f32 - 48.0) * 0.005; 2])
            .collect(),
    };
    let mut file = File::create(&path).unwrap();
    Audio::write_wav_header(&mut file, 48_000, FRAMES, 2).unwrap();
    head.write_wav_pcm(&mut file, 2).unwrap();
    // The rest stays a hole, so the source takes no room on the disk.
    file.set_len(44 + FRAMES as u64 * 8).unwrap();
    assert!(file.metadata().unwrap().len() > 128 * 1024 * 1024);
    fs::write(&sfz, "<region> sample=large.wav key=60").unwrap();
    let mut session = fixture_session();
    let report = install_sfz(&mut session, &sfz, |name| {
        File::open(folder.path().join(name)).map(Some)
    });
    assert_eq!(report["summary"], "Imported 1 zone");
    let document = session.document();
    let slot = &document.manifest()["tracks"][0]["instrument"]["mosaicSamples"][0]["sample"];
    let staged = Path::new(slot.as_str().unwrap());
    assert_eq!(fs::metadata(staged).unwrap().len(), 44 + FRAMES as u64 * 8);
    // Neither the decoded audio nor an open file stays with the edit.
    assert!(document.resident_sample(staged).is_none());
    assert!(document.streamed_sample(staged).is_none());
    assert_plays(&session);
}
