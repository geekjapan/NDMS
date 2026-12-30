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

struct PlacedFonts {
    ctx: Context,
    app: crate::Desktop,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

impl PlacedFonts {
    /// A project with an untouched and an edited instrument, an audio track and both racks,
    /// beside an approved folder that holds one SF2 and one SFZ file.
    fn new() -> Self {
        mod fixture {
            include!("../../../../crates/mcp/tests/support/synthetic_sf2.rs");
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("Bank");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("Keys.sf2"), fixture::synthetic_sf2()).unwrap();
        fs::write(root.join("Bell.sfz"), "<region> sample=tone.wav key=64").unwrap();
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 1024],
        }
        .write_wav(&root.join("tone.wav"))
        .unwrap();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.style_mut(|style| style.animation_time = 0.);
        let mut app = crate::Desktop::empty(None, Vec::new());
        app.browser_visible = true;
        app.workspace = Some(crate::Workspace::new(
            ProjectDocument::new()
                .with_manifest(serde_json::json!({"formatVersion":39,"tracks":[
                    {"type":1,"name":"Plain","instrument":{"kind":0},"midiClips":[
                        {"startBeat":2,"lengthBeats":4,"notes":[]}]},
                    {"type":1,"name":"Edited","instrument":{"kind":6,"params":[0.25]}},
                    {"type":0,"name":"Tape"},
                    {"type":1,"name":"Layers","instrument":{"kind":3}},
                    {"type":1,"name":"Pads","instrument":{"kind":4}}
                ]}))
                .unwrap(),
            &ctx,
            false,
        ));
        app.browser.preferences.sample_player.auto = false;
        app.browser.approve_folder(&ctx, &root).unwrap();
        let mut fonts = Self {
            ctx,
            app,
            root,
            _dir: dir,
        };
        fonts.wait(|app| app.browser.scans.is_empty());
        fonts
    }

    fn session(&mut self) -> &mut ProjectSession {
        &mut self.app.workspace.as_mut().unwrap().session
    }

    fn manifest(&mut self) -> serde_json::Value {
        self.session().document().manifest().clone()
    }

    fn kinds(&mut self) -> Vec<i64> {
        self.manifest()["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|track| track["instrument"]["kind"].as_i64().unwrap_or(-9))
            .collect()
    }

    fn wait(&mut self, done: impl Fn(&mut crate::Desktop) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.app.poll_panels(&self.ctx);
            let frame = desktop_frame(&self.ctx, &mut self.app, vec![]);
            if done(&mut self.app) {
                return;
            }
            let text: Vec<_> = frame
                .shapes
                .iter()
                .filter_map(|paint| match &paint.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            let notice = self.app.notice.as_ref().map(|notice| &notice.message);
            assert!(Instant::now() < deadline, "{notice:?}\n{text:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Queues the file as a drop of its browser row on `target` does.
    fn place(&mut self, file: &str, target: device_drop::Target) {
        let stamp = self.session().stamp();
        mosaic::Instrument::new(&self.root.join(file), stamp).place(&self.ctx, target);
        self.wait(|app| {
            app.modal.is_some()
                || app.notice.is_some()
                || app.workspace.as_ref().unwrap().session.stamp() != stamp
        });
    }

    fn track(&mut self, index: usize) -> TrackId {
        self.session().track_id(index).unwrap()
    }
}

/// DeviceInsertService.cs:184-189 and 232-246: a plain instrument is replaced where it is and
/// keeps its clips; the file has one undo step.
#[test]
fn f1799_a_dropped_soundfont_replaces_a_plain_instrument_in_place() {
    let mut fonts = PlacedFonts::new();
    let before = fonts.manifest();
    let track = fonts.track(0);
    fonts.place("Keys.sf2", device_drop::Target::track(track));
    assert_eq!(fonts.kinds(), [17, 6, -9, 3, 4]);
    let after = fonts.manifest();
    assert_eq!(after["tracks"][0]["name"], "Plain");
    assert_eq!(after["tracks"][0]["midiClips"], before["tracks"][0]["midiClips"]);
    let zones = fonts.session().mosaic_zone_layout(track).unwrap();
    assert!(!zones.is_empty());
    let session = fonts.session();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);

    let path = fonts.root.with_file_name("Placed.nota");
    let ctx = fonts.ctx.clone();
    assert!(fonts.app.save_to(&ctx, &path, false));
    let mut reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let track = reopened.track_id(0).unwrap();
    assert_eq!(reopened.mosaic_zone_layout(track).unwrap(), zones);
    assert!(!reopened.can_undo());
    reopened
        .apply_manual(reopened.stamp(), &[Command::SetTempo { bpm: 90. }])
        .unwrap();
}

/// An edited sound is only replaced after the user agrees, as with every other instrument.
#[test]
fn f1799_replacing_an_edited_instrument_with_a_soundfont_asks_first() {
    let mut fonts = PlacedFonts::new();
    let before = fonts.manifest();
    let track = fonts.track(1);
    fonts.place("Bell.sfz", device_drop::Target::track(track));
    assert!(matches!(
        fonts.app.modal,
        Some(crate::Modal::BrowserDeviceDrop {
            question: "Replace the current instrument sound?",
            ..
        })
    ));
    assert_eq!(fonts.manifest(), before);
    let stamp = fonts.session().stamp();
    let Some(crate::Modal::BrowserDeviceDrop { request, .. }) = fonts.app.modal.take() else {
        unreachable!()
    };
    let ctx = fonts.ctx.clone();
    fonts
        .app
        .dispatch(crate::Action::BrowserDeviceDrop(request, true), &ctx);
    assert_ne!(fonts.session().stamp(), stamp);
    assert_eq!(fonts.kinds(), [0, 17, -9, 3, 4]);
    assert_eq!(
        fonts.session().mosaic_zone_layout(track).unwrap()[0].keys,
        [64, 64]
    );
}

/// DeviceInsertService.cs:383-406: racks gain a chain, and a Drum Rack its next free pad.
#[test]
fn f1799_a_soundfont_becomes_a_rack_chain_or_the_next_free_pad() {
    for (index, triggers) in [(3, [-1, -1]), (4, [36, 37])] {
        let mut fonts = PlacedFonts::new();
        let track = fonts.track(index);
        for file in ["Keys.sf2", "Bell.sfz"] {
            fonts.place(file, device_drop::Target::track(track));
            assert!(fonts.app.modal.is_none(), "{file}");
        }
        assert_eq!(fonts.kinds(), [0, 6, -9, 3, 4]);
        let session = fonts.session();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let state = session.rack_state(rack).unwrap();
        let chains: Vec<_> = state
            .chains
            .iter()
            .map(|chain| (chain.instrument.kind, chain.trigger))
            .collect();
        assert_eq!(chains.len(), 2);
        for ((kind, trigger), expected) in chains.into_iter().zip(triggers) {
            assert_eq!(kind, 17);
            if index == 4 {
                assert_eq!(trigger, expected);
            }
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap().chains.len(), 1);
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
    }
}

/// DeviceInsertService.cs:150-181 and 232-289: which track takes a SoundFont dropped on a lane
/// (Arrangement) or a column (Session).
#[test]
fn f1799_lanes_and_columns_choose_the_pinned_target() {
    use device_drop::Target;

    let mut fonts = PlacedFonts::new();
    let path = fonts.root.join("Keys.sf2");
    let ctx = Context::default();
    let point = egui::pos2(80., 80.);
    for (index, column, in_place) in [
        (0, false, true),
        (2, false, false),
        (3, false, false),
        (4, false, false),
        (0, true, true),
        (2, true, false),
        (3, true, true),
        (4, true, true),
    ] {
        for from_library in [true, false] {
            let session = fonts.session();
            let track = session.track_id(index).unwrap();
            let stamp = session.stamp();
            if from_library {
                egui::DragAndDrop::set_payload(&ctx, mosaic::Instrument::new(&path, stamp));
            }
            let mut taken = false;
            let mut input = egui::RawInput {
                events: vec![egui::Event::PointerMoved(point)],
                ..Default::default()
            };
            if from_library {
                input.events.push(pointer_button(point, false));
            } else {
                input.dropped_files.push(egui::DroppedFile {
                    path: Some(path.clone()),
                    ..Default::default()
                });
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    taken |= device_drop::timeline_drop(
                        ui,
                        ui.max_rect(),
                        session,
                        track,
                        2,
                        3.,
                        column,
                    );
                });
            });
            assert!(taken, "{index} {column} {from_library}");
            let source = mosaic::Instrument::take(&ctx).unwrap();
            assert_eq!(source.from_library, from_library);
            let target = source.target.unwrap();
            if in_place {
                assert!(matches!(target, Target::Track { track: on, .. } if on == track));
            } else {
                assert!(
                    matches!(target, Target::NewTrack { beat: 3., after } if after == column.then_some(track))
                );
            }
        }
    }
}

/// DeviceInsertService.cs:221-229: a double-click plays the file on the selected plain
/// instrument track. Alt, a rack, an audio track or no selection starts a track.
#[test]
fn f1814_double_clicking_a_soundfont_file_uses_the_selected_track() {
    for (selected, alt, expected) in [
        (Some(0), false, vec![17, 6, -9, 3, 4]),
        (Some(0), true, vec![0, 6, -9, 3, 4, 17]),
        (Some(2), false, vec![0, 6, -9, 3, 4, 17]),
        (Some(3), false, vec![0, 6, -9, 3, 4, 17]),
        (None, false, vec![0, 6, -9, 3, 4, 17]),
    ] {
        let mut fonts = PlacedFonts::new();
        let track = selected.map(|index| fonts.track(index));
        let workspace = fonts.app.workspace.as_mut().unwrap();
        workspace.arrangement.selection = None;
        if let Some(track) = track {
            workspace.arrangement.select(track);
        }
        fonts.app.browser.select_tab(Tab::Files);
        fonts.app.browser.query = "Bell".into();
        fonts.wait(|_| true);
        let ctx = fonts.ctx.clone();
        let output = desktop_frame(&ctx, &mut fonts.app, vec![]);
        let pos = label_position(&output, "Bell.sfz")
            .unwrap_or_else(|| panic!("the file row is missing"));
        let stamp = fonts.session().stamp();
        for pressed in [true, false, true, false] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 650.0))),
                    modifiers: egui::Modifiers {
                        alt,
                        ..Default::default()
                    },
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers {
                                alt,
                                ..Default::default()
                            },
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    let mut actions = Vec::new();
                    fonts.app.draw(ctx, &mut actions);
                    for action in actions {
                        fonts.app.dispatch(action, ctx);
                    }
                },
            );
        }
        fonts.wait(|app| app.workspace.as_ref().unwrap().session.stamp() != stamp);
        assert_eq!(fonts.kinds(), expected, "{selected:?} {alt}");
        if expected.len() == 6 {
            let created = &fonts.manifest()["tracks"][5];
            assert_eq!(created["midiClips"][0]["startBeat"], 0.0);
            assert_eq!(created["midiClips"][0]["lengthBeats"], 4.0);
        }
        let session = fonts.session();
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
    }
}

/// SoundFontInsert.cs:14: a file that won't load changes nothing and says why.
#[test]
fn f1799_an_unreadable_soundfont_leaves_the_project_alone() {
    let mut fonts = PlacedFonts::new();
    fs::write(fonts.root.join("Bell.sfz"), "<region> sample=missing.wav").unwrap();
    let before = fonts.manifest();
    let track = fonts.track(0);
    let stamp = fonts.session().stamp();
    fonts.place("Bell.sfz", device_drop::Target::track(track));
    assert_eq!(fonts.session().stamp(), stamp);
    assert_eq!(fonts.manifest(), before);
    assert!(fonts.app.notice.is_some());
    assert!(!fonts.session().can_undo());
}

/// Only the places that take an instrument take a SoundFont, and one drop is used once.
#[test]
fn f1799_a_soundfont_only_lands_where_an_instrument_can() {
    use device_drop::Target;

    let mut fonts = PlacedFonts::new();
    let path = fonts.root.join("Bell.sfz");
    let ctx = Context::default();
    let point = egui::pos2(80., 80.);
    let session = fonts.session();
    let (plain, tape) = (session.track_id(0).unwrap(), session.track_id(2).unwrap());
    for (target, stage, lands) in [
        (Target::track(plain), None, true),
        (Target::track(plain), Some(DeviceKind::Instrument), true),
        (Target::track(plain), Some(DeviceKind::Midi), false),
        (Target::track(plain), Some(DeviceKind::Audio), false),
        (Target::Master, None, false),
        (
            Target::NewTrack {
                beat: 1.,
                after: None,
            },
            None,
            true,
        ),
        (Target::track(tape), Some(DeviceKind::Audio), false),
    ] {
        egui::DragAndDrop::set_payload(&ctx, mosaic::Instrument::new(&path, session.stamp()));
        let mut taken = 0;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(point),
                    pointer_button(point, false),
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for _ in 0..2 {
                        taken += usize::from(device_drop::drop_on(
                            ui,
                            ui.max_rect(),
                            session,
                            target,
                            stage,
                            None,
                        ));
                    }
                });
            },
        );
        assert_eq!(taken, usize::from(lands), "{stage:?}");
        assert_eq!(mosaic::Instrument::take(&ctx).is_some(), lands);
        egui::DragAndDrop::clear_payload(&ctx);
    }
}
