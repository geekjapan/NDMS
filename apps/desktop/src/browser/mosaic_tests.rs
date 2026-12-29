// SPDX-License-Identifier: AGPL-3.0-only

#[test]
fn f1273_files_and_instrument_rows_open_mosaic_instead_of_inserting_audio() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("Test Pack");
    fs::create_dir_all(root.join("samples")).unwrap();
    let sfz = root.join("Two.sfz");
    fs::write(&sfz, "<control> label_cc3=Pulse\n#include \"layers.inc\"").unwrap();
    fs::write(
        root.join("layers.inc"),
        r"<group> hicc3=63 <region> key=41 sample=samples\tone.wav
        <group> locc3=64 <region> key=72 sample=samples\tone.wav",
    )
    .unwrap();
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 2048],
    }
    .write_wav(&root.join("samples/tone.wav"))
    .unwrap();
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.style_mut(|style| style.animation_time = 0.);
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.browser_visible = true;
    app.workspace = Some(crate::Workspace::new(ProjectDocument::new(), &ctx, false));
    app.browser.preferences.sample_player.auto = false;
    app.browser.approve_folder(&ctx, &root).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !app.browser.scans.is_empty() {
        app.poll_panels(&ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    let before = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    app.browser.select_tab(Tab::Instruments);
    click_label(&ctx, &mut app, "Mosaic · SF2 / SFZ");
    click_label(&ctx, &mut app, "Two.sfz");
    assert!(matches!(app.browser.tab, Tab::Files));
    assert_eq!(app.browser.selected.as_ref(), Some(&sfz));
    desktop_frame(&ctx, &mut app, vec![]);
    click_label(&ctx, &mut app, "Open in Mosaic…");
    let wait = |app: &mut crate::Desktop, label: &str| {
        loop {
            let output = desktop_frame(&ctx, app, vec![]);
            if label_position(&output, label).is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "Missing {label}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait(&mut app, "Add Mosaic track");
    click_label(&ctx, &mut app, "Pulse 0–63");
    wait(&mut app, "Pulse 64–127");
    click_label(&ctx, &mut app, "Pulse 64–127");
    wait(&mut app, "Add Mosaic track");
    wait(&mut app, "cc3=64");
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    click_label(&ctx, &mut app, "Add Mosaic track");
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    assert_eq!(session.mosaic_zone_layout(track).unwrap()[0].keys, [72, 72]);
    assert!(session.track_id(1).is_none());
    assert!(app.browser.pending.is_none());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.mosaic_zone_layout(track).unwrap()[0].keys, [72, 72]);
}

#[test]
fn f1273_browser_preview_uses_the_first_playable_zone_and_rejects_escaped_dependencies() {
    mod fixture {
        include!("../../../../crates/mcp/tests/support/synthetic_sf2.rs");
    }
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("Bank");
    fs::create_dir(&root).unwrap();
    let sf2 = root.join("Test.SF2");
    fs::write(&sf2, fixture::synthetic_sf2()).unwrap();
    let sfz = root.join("Test.SFZ");
    fs::write(&sfz, "<region> sample=tone.wav key=41 lovel=20 hivel=32").unwrap();
    let audio = Audio {
        sample_rate: 48_000,
        frames: vec![[0.2; 2]; 2400],
    };
    audio.write_wav(&root.join("tone.wav")).unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    for file in [&sf2, &sfz] {
        let preview = sample_player::Sample::decode(file.clone(), &cancel).unwrap();
        assert_eq!(preview.rate, 48_000);
        assert_eq!(preview.samples.len(), 48_000);
        assert!(
            preview.samples[..2400]
                .iter()
                .flatten()
                .any(|s| s.abs() > 0.001)
        );
        assert!(
            preview.samples[4800..]
                .iter()
                .flatten()
                .all(|s| s.abs() < 0.00001)
        );
    }
    audio.write_wav(&base.join("outside.wav")).unwrap();
    fs::write(&sfz, "<region> sample=../outside.wav key=60").unwrap();
    assert!(audition::render_mosaic(&sfz, &cancel).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&base, root.join("alias")).unwrap();
        fs::write(&sfz, "<region> sample=alias/outside.wav key=60").unwrap();
        assert!(audition::render_mosaic(&sfz, &cancel).is_err());
    }
}

#[test]
fn f1273_external_track_drop_opens_a_local_picker_without_folder_access() {
    let ctx = Context::default();
    let dir = tempfile::tempdir().unwrap();
    let sfz = dir.path().canonicalize().unwrap().join("Outside.sfz");
    fs::write(&sfz, "<region> sample=neighbor.wav key=60").unwrap();
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 1024],
    }
    .write_wav(&sfz.with_file_name("neighbor.wav"))
    .unwrap();
    let session = ProjectSession::new(ProjectDocument::new());
    let point = egui::pos2(80., 80.);
    let drop_file = |path| {
        let mut received = false;
        let _ = ctx.run(
            egui::RawInput {
                dropped_files: vec![egui::DroppedFile {
                    path: Some(path),
                    ..Default::default()
                }],
                events: vec![egui::Event::PointerMoved(point)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    received |= device_drop::drop_on(
                        ui,
                        ui.max_rect(),
                        &session,
                        device_drop::Target::NewTrack {
                            beat: 0.,
                            after: None,
                        },
                        None,
                        None,
                    );
                });
            },
        );
        received
    };
    assert!(!drop_file(sfz.with_file_name("neighbor.wav")));
    assert!(mosaic::Instrument::take(&ctx).is_none());
    assert!(drop_file(sfz.clone()));
    let request = mosaic::Instrument::take(&ctx).unwrap();
    assert_eq!(request.stamp, session.stamp());
    assert_eq!(request.path, sfz);
    assert!(!request.from_library);
    let mut draft = crate::devices_editor::MosaicFileImport::new(
        request.stamp,
        request.path,
        request.from_library,
    );
    let mut project = session;
    let mut result = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let frame = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draft.review(ui, &mut project, &mut result);
            });
        });
        if label_position(&frame, "Select the referenced file · neighbor.wav").is_some() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(result.is_none());
    assert!(project.track_id(0).is_none());
}
