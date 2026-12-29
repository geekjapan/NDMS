// SPDX-License-Identifier: AGPL-3.0-only

/// A project beside an approved folder of synthetic samples, for the Create multisample window.
struct Sampling {
    fonts: PlacedFonts,
}

impl Sampling {
    fn new() -> Self {
        let mut fonts = PlacedFonts::new();
        let state = fonts._dir.path().canonicalize().unwrap().join("state");
        fonts.app.browser.state_root = Some(state);
        let piano = fonts.root.join("Grand Piano");
        fs::create_dir_all(piano.join("release")).unwrap();
        for (name, note) in [
            ("piano_C3_soft.wav", 60),
            ("piano_C3_hard.wav", 60),
            ("piano_G3_soft.wav", 67),
            ("piano_G3_hard.wav", 67),
            ("release/piano_C3_rel.wav", 60),
            ("bell_C5.wav", 84),
        ] {
            let hertz = 440.0 * ((f64::from(note) - 69.0) / 12.0).exp2();
            let frame = |frame: i32| {
                let phase = f64::from(frame) / 48_000.0 * hertz * std::f64::consts::TAU;
                [(phase.sin() * 0.4) as f32; 2]
            };
            Audio {
                sample_rate: 48_000,
                frames: (0..36_000).map(frame).collect(),
            }
            .write_wav(&piano.join(name))
            .unwrap();
        }
        fonts.app.browser.requests.push(Request::Refresh);
        fonts.wait(|app| app.browser.scans.is_empty() && app.browser.requests.is_empty());
        Self { fonts }
    }

    fn open(&mut self, card: Option<crate::multisample::Card>) {
        crate::multisample::Request {
            stamp: self.fonts.session().stamp(),
            inputs: vec![self.fonts.root.join("Grand Piano")],
            card,
            from_library: true,
        }
        .queue(&self.fonts.ctx);
        self.wait_for("Create 2 presets");
    }

    fn frame(&mut self) -> egui::FullOutput {
        desktop_frame(&self.fonts.ctx, &mut self.fonts.app, vec![])
    }

    fn wait_for(&mut self, label: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while label_position(&self.frame(), label).is_none() {
            assert!(Instant::now() < deadline, "Missing {label}: {:?}", self.texts());
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn texts(&mut self) -> Vec<String> {
        let shapes = self.frame().shapes;
        let text = |paint: egui::epaint::ClippedShape| match paint.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        };
        let texts = shapes.into_iter().filter_map(text);
        // The window is drawn last, above everything else.
        texts.skip_while(|text| text != "Create multisample").collect()
    }

    /// Clicks a label of the window, which lies above any other with the same text.
    fn click(&mut self, label: &str) {
        let output = self.frame();
        let pos = output.shapes.iter().rev().find_map(|paint| match &paint.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        });
        self.press(pos.unwrap_or_else(|| panic!("Missing {label:?}")));
    }

    fn press(&mut self, pos: egui::Pos2) {
        let down = vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)];
        desktop_frame(&self.fonts.ctx, &mut self.fonts.app, down);
        let up = vec![pointer_button(pos, false)];
        desktop_frame(&self.fonts.ctx, &mut self.fonts.app, up);
    }

    /// Where the check boxes of the instrument list are.
    fn left_edge(&mut self) -> f32 {
        label_position(&self.frame(), "Instruments").unwrap().x - 24.0
    }

    fn create(&mut self) {
        let before = self.fonts.session().stamp();
        self.click("Create 2 presets");
        self.fonts
            .wait(|app| app.workspace.as_ref().unwrap().session.stamp() != before);
    }

    fn presets(&self) -> Vec<String> {
        let state = self.fonts.app.browser.state_root.as_ref().unwrap();
        let folder = state.join("Mosaic Packs/Grand Piano");
        let mut names: Vec<_> = fs::read_dir(folder)
            .map(|entries| {
                let name = |entry: std::io::Result<fs::DirEntry>| entry.unwrap().file_name();
                entries.map(name).map(|name| name.into_string().unwrap()).collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

/// MosaicCreateWindow.cs:134-330 and MainWindow.Mosaic.cs:36-61.
#[test]
fn f1273_the_create_window_corrects_the_octave_and_the_range_before_it_saves() {
    let mut bank = Sampling::new();
    let before = bank.fonts.manifest();
    bank.open(None);
    let texts = bank.texts();
    let shown = |texts: &[String], wanted: &str| texts.iter().any(|text| text == wanted);
    // The samples sound an octave above their names, and the detector says so.
    assert!(
        texts.iter().any(|text| text.contains("offset is a stable +12")),
        "{texts:?}"
    );
    assert!(shown(&texts, "C3 → C4"), "{texts:?}");
    assert!(shown(&texts, "6 files · 1.7 MB"), "{texts:?}");
    assert!(shown(&texts, "C3 – G5 · 5 zones"), "{texts:?}");
    assert!(shown(&texts, "±12 st"));
    assert!(shown(&texts, "soft 1–63 · hard 64–127"), "{texts:?}");
    let place = "Presets will appear in Nota Mosaic → Packs → Grand Piano. The first one opens on a new track.";
    assert!(shown(&texts, place), "{:?}", texts.last_chunk::<6>());

    bank.click("C4 = 60");
    let texts = bank.texts();
    assert!(shown(&texts, "C3") && !shown(&texts, "C3 → C4"), "{texts:?}");
    assert!(shown(&texts, "C2 – G4 · 5 zones"), "{texts:?}");
    bank.click("C3 = 60");
    for _ in 0..3 {
        bank.click("−");
    }
    bank.click("Seq");
    let texts = bank.texts();
    assert!(shown(&texts, "±9 st"), "{texts:?}");
    assert!(shown(&texts, "D#3 – E5 · 5 zones"), "{texts:?}");
    assert_eq!(bank.fonts.manifest(), before);
    assert!(bank.presets().is_empty());

    bank.create();
    assert_eq!(bank.presets(), ["Bell.notapreset", "Piano.notapreset"]);
    let notice = bank.fonts.app.notice.as_ref().unwrap().message.clone();
    assert_eq!(notice, "Created 2 presets, loaded Piano.");
    assert_eq!(bank.fonts.kinds(), [0, 6, -9, 3, 4, 17]);
    let after = bank.fonts.manifest();
    assert_eq!(after["tracks"][5]["midiClips"][0]["lengthBeats"], 4.0);
    let track = bank.fonts.track(5);
    let zones = bank.fonts.session().mosaic_zone_layout(track).unwrap();
    assert_eq!(zones.len(), 5);
    assert_eq!(zones.iter().map(|zone| zone.keys[0]).min(), Some(51));
    assert_eq!(zones.iter().map(|zone| zone.keys[1]).max(), Some(76));
    assert_eq!(zones.iter().filter(|zone| zone.release).count(), 1);
    // A project says nothing about where the samples were.
    let root = bank.fonts.root.to_str().unwrap().to_owned();
    assert!(!after.to_string().contains(&root));

    let session = bank.fonts.session();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

impl Sampling {
    /// The labels of the Packs folder, once `done` accepts them.
    fn packs(&mut self, done: impl Fn(&[String]) -> bool) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let presets = self.fonts.app.browser.pack_presets(&self.fonts.ctx);
            let labels: Vec<_> = presets.iter().map(|preset| preset.label()).collect();
            if done(&labels) {
                return labels;
            }
            assert!(Instant::now() < deadline, "{labels:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// MainWindow.Mosaic.cs:49 rebuilds the browser once the presets are written, and
/// DeviceChainView.Instruments.cs:141-182 lists them on the card.
#[test]
fn f1760_the_presets_that_the_window_creates_join_the_packs_and_the_card() {
    let mut bank = Sampling::new();
    assert!(bank.packs(|_| true).is_empty());
    bank.open(None);
    bank.create();
    let labels = bank.packs(|labels| !labels.is_empty());
    assert_eq!(labels, ["Grand Piano / Bell", "Grand Piano / Piano"]);

    // The card of the new track names its preset, and steps to the one before it.
    let track = bank.fonts.track(5);
    let app = &mut bank.fonts.app;
    app.inspector = crate::Inspector::Devices;
    app.show_mixer = false;
    app.dispatch(crate::Action::SelectTrack(track), &bank.fonts.ctx);
    bank.wait_for("Mosaic");
    bank.click("Mosaic");
    bank.wait_for("Grand Piano / Piano");
    let before = bank.fonts.manifest();
    bank.click("Grand Piano / Piano");
    bank.wait_for("Previous preset");
    bank.click("Previous preset");
    let old = bank.fonts.session().stamp();
    bank.fonts
        .wait(|app| app.workspace.as_ref().unwrap().session.stamp() != old);
    let session = bank.fonts.session();
    assert_eq!(session.stamp().revision, old.revision + 1);
    assert_eq!(session.mosaic_layout(track).unwrap().name, "Bell");
    assert_eq!(session.mosaic_zone_layout(track).unwrap().len(), 1);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f1273_only_the_checked_instruments_become_presets() {
    let mut bank = Sampling::new();
    bank.open(None);
    let bell = label_position(&bank.frame(), "bell").expect("the bell row");
    // The check box is at the left of the row.
    let pos = egui::pos2(bank.left_edge(), bell.y + 8.0);
    bank.press(pos);
    let before = bank.fonts.session().stamp();
    bank.click("Create 1 preset");
    bank.fonts
        .wait(|app| app.workspace.as_ref().unwrap().session.stamp() != before);
    assert_eq!(bank.presets(), ["Piano.notapreset"]);
}

#[test]
fn f1273_the_window_can_be_left_at_any_point_without_a_change() {
    let mut bank = Sampling::new();
    let before = bank.fonts.manifest();
    crate::multisample::Request {
        stamp: bank.fonts.session().stamp(),
        inputs: vec![bank.fonts.root.join("Grand Piano")],
        card: None,
        from_library: true,
    }
    .queue(&bank.fonts.ctx);
    bank.wait_for("Create multisample");
    bank.click("Cancel");
    assert!(!bank.texts().iter().any(|text| text == "Create multisample"));
    bank.open(None);
    let ctx = bank.fonts.ctx.clone();
    let escape = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    desktop_frame(&ctx, &mut bank.fonts.app, vec![escape]);
    assert!(!bank.texts().iter().any(|text| text == "Create multisample"));
    assert!(bank.presets().is_empty());
    assert_eq!(bank.fonts.manifest(), before);
}

/// MainWindow.Mosaic.cs:42-58: the Mosaic that the folder was dropped on takes the first preset
/// and keeps its clips and settings. Any other track leaves it to a new one.
#[test]
fn f1273_a_folder_dropped_on_a_mosaic_replaces_its_program_in_place() {
    use crate::multisample::Card;

    let mut bank = Sampling::new();
    let track = bank.fonts.track(0);
    bank.fonts.place("Keys.sf2", device_drop::Target::track(track));
    let device = bank
        .fonts
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let session = bank.fonts.session();
    let volume = Command::SetDeviceParameter {
        device,
        index: 0,
        value: 0.25,
    };
    session.apply(session.stamp(), &[volume]).unwrap();
    let before = bank.fonts.manifest();
    bank.open(Some(Card::Track(track)));
    let place = "Presets will appear in Nota Mosaic → Packs → Grand Piano. The first one replaces the program on Plain.";
    assert!(bank.texts().iter().any(|text| text == place));
    bank.create();
    assert_eq!(bank.fonts.kinds(), [17, 6, -9, 3, 4]);
    let after = bank.fonts.manifest();
    assert_eq!(after["tracks"][0]["midiClips"], before["tracks"][0]["midiClips"]);
    let session = bank.fonts.session();
    assert_eq!(session.mosaic_zone_layout(track).unwrap().len(), 5);
    let layout = session.mosaic_layout(track).unwrap();
    assert_eq!((layout.name.as_str(), layout.source_kind.as_str()), ("Piano", "folder"));
    let settings = |document: &ProjectDocument| {
        let instrument = &document.manifest()["tracks"][0]["instrument"];
        ndms_instruments::read_parameter_values(document, instrument).unwrap()
    };
    assert!((settings(session.document())[0] - 0.25).abs() < 1e-6);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);

    // The saved project plays the same without the samples it was made from.
    let zones = session.mosaic_zone_layout(track).unwrap();
    let saved = bank.fonts._dir.path().join("saved.nota");
    let ctx = bank.fonts.ctx.clone();
    assert!(bank.fonts.app.save_to(&ctx, &saved, false));
    fs::remove_dir_all(bank.fonts.root.join("Grand Piano")).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&saved).unwrap());
    let track = reopened.track_id(0).unwrap();
    assert_eq!(reopened.mosaic_zone_layout(track).unwrap(), zones);
    assert_eq!(reopened.mosaic_layout(track).unwrap().file_slots.len(), 5);

    let mut bank = Sampling::new();
    let edited = bank.fonts.track(1);
    bank.open(Some(Card::Track(edited)));
    bank.create();
    assert_eq!(bank.fonts.kinds(), [0, 6, -9, 3, 4, 17]);
}

/// MosaicInstrumentCard.cs:1279-1284: an SFZ in the folder is the instrument itself.
#[test]
fn f1273_a_dropped_folder_with_an_sfz_loads_it_into_the_card() {
    use crate::multisample::{Card, Request};

    let mut bank = Sampling::new();
    let piano = bank.fonts.root.join("Grand Piano");
    fs::write(piano.join("Main.sfz"), "<region> sample=bell_C5.wav key=72").unwrap();
    let track = bank.fonts.track(0);
    let before = bank.fonts.manifest();
    let stamp = bank.fonts.session().stamp();
    let request = Request {
        stamp,
        inputs: vec![piano],
        card: Some(Card::Track(track)),
        from_library: true,
    };
    request.clone().queue(&bank.fonts.ctx);
    bank.fonts
        .wait(|app| app.workspace.as_ref().unwrap().session.stamp() != stamp);
    assert_eq!(bank.fonts.kinds(), [17, 6, -9, 3, 4]);
    let session = bank.fonts.session();
    assert_eq!(session.mosaic_zone_layout(track).unwrap()[0].keys, [72, 72]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);

    // In a rack it stays in its chain, while a multisample gets a new track.
    let rack = bank.fonts.track(3);
    let device = bank
        .fonts
        .session()
        .device_id(rack, DeviceKind::Instrument, 0)
        .unwrap();
    bank.fonts.place(
        "Keys.sf2",
        device_drop::Target::Rack {
            track: rack,
            rack: device_drop::RackTarget {
                device,
                outer_chain: None,
                kind: ndms_racks::RackKind::Instrument,
                placement: device_drop::RackPlacement::NewChain { pad: None },
            },
        },
    );
    let session = bank.fonts.session();
    let device = session.device_id(rack, DeviceKind::Instrument, 0).unwrap();
    let zones = |session: &ProjectSession| {
        session.rack_mosaic_zone_layout_at(device, None, 0).unwrap()
    };
    let soundfont = zones(session);
    let stamp = session.stamp();
    let card = Card::Chain {
        rack: device,
        outer_chain: None,
        chain: 0,
    };
    Request {
        stamp,
        card: Some(card),
        ..request
    }
    .queue(&bank.fonts.ctx);
    bank.fonts.wait(|app| app.modal.is_some());
    bank.wait_for("Replace");
    bank.click("Replace");
    bank.fonts
        .wait(|app| app.workspace.as_ref().unwrap().session.stamp() != stamp);
    assert_ne!(zones(bank.fonts.session()), soundfont);
    assert_eq!(zones(bank.fonts.session())[0].keys, [72, 72]);
    fs::remove_file(bank.fonts.root.join("Grand Piano/Main.sfz")).unwrap();
    let kinds = bank.fonts.kinds();
    bank.open(Some(card));
    bank.create();
    assert_eq!(bank.fonts.kinds().len(), kinds.len() + 1);
}

/// The folder menu of BrowserView.cs:1773-1780. Only approved folders are read.
#[test]
fn f1273_a_folder_row_offers_the_window_and_can_be_dragged() {
    use crate::multisample::Request;

    let mut bank = Sampling::new();
    bank.fonts.app.browser.select_tab(Tab::Files);
    let root = bank.fonts.root.clone();
    bank.fonts.app.browser.files.expanded.insert(root.clone());
    let ctx = bank.fonts.ctx.clone();
    bank.frame();
    let row = label_position(&bank.frame(), "Grand Piano").expect("the folder row");
    let button = |pressed, button| egui::Event::PointerButton {
        pos: row,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let secondary = egui::PointerButton::Secondary;
    let app = &mut bank.fonts.app;
    desktop_frame(&ctx, app, vec![egui::Event::PointerMoved(row), button(true, secondary)]);
    desktop_frame(&ctx, app, vec![button(false, secondary)]);
    desktop_frame(&ctx, app, vec![]);
    click_label(&ctx, app, "Create multisample…");
    bank.wait_for("Create 2 presets");
    bank.click("Cancel");

    let row = label_position(&bank.frame(), "Grand Piano").expect("the folder row");
    let app = &mut bank.fonts.app;
    desktop_frame(&ctx, app, vec![egui::Event::PointerMoved(row), pointer_button(row, true)]);
    let away = row + vec2(60.0, 40.0);
    desktop_frame(&ctx, app, vec![egui::Event::PointerMoved(away)]);
    desktop_frame(&ctx, app, vec![]);
    let dragged = egui::DragAndDrop::payload::<mosaic::Folder>(&ctx).expect("a folder drag");
    assert_eq!(dragged.0, root.join("Grand Piano"));
    desktop_frame(&ctx, app, vec![pointer_button(away, false)]);

    // A folder that nobody approved is not read, whoever asks for it.
    let private = bank.fonts._dir.path().canonicalize().unwrap().join("Private");
    fs::create_dir(&private).unwrap();
    Request {
        stamp: bank.fonts.session().stamp(),
        inputs: vec![private],
        card: None,
        from_library: true,
    }
    .queue(&ctx);
    assert!(bank.texts().is_empty());
}

/// As many files as one Mosaic holds. The window keeps answering while they are read, saved and
/// loaded, and the project takes them in one step.
#[test]
fn f1273_a_very_large_folder_never_holds_up_the_window() {
    let mut bank = Sampling::new();
    let folder = bank.fonts._dir.path().canonicalize().unwrap().join("Large");
    fs::create_dir(&folder).unwrap();
    let audio = Audio {
        sample_rate: 48_000,
        frames: vec![[0.2; 2]; 64],
    };
    let path = |index: u32| {
        // 64 keys from C2, each with 64 round-robin steps.
        let note = multisample_note(36 + index / 64);
        folder.join(format!("grain_{note}_rr{}.wav", index % 64 + 1))
    };
    audio.write_wav(&path(0)).unwrap();
    for index in 1..4096 {
        fs::copy(path(0), path(index)).unwrap();
    }
    let before = bank.fonts.manifest();
    let gate = crate::multisample::Gate::default();
    let ctx = &bank.fonts.ctx;
    ctx.data_mut(|data| data.insert_temp(egui::Id::NULL, gate.clone()));
    // Every pass draws a frame. The work begins once the window has told ten times what it does,
    // however fast the work is.
    let deadline = Instant::now() + Duration::from_secs(100);
    let frames = |bank: &mut Sampling,
                  tells: &str,
                  start: &dyn Fn(&mut Sampling),
                  done: &dyn Fn(&mut Sampling, &[String]) -> bool| {
        let mut held = Some(gate.lock().unwrap());
        start(bank);
        let mut told = 0;
        loop {
            let texts = bank.texts();
            if done(bank, &texts) {
                assert!(held.is_none(), "The work was done before it began: {texts:?}");
                break;
            }
            assert!(Instant::now() < deadline, "{texts:?}");
            told += usize::from(texts.iter().any(|text| text.starts_with(tells)));
            if told > 10 {
                held = None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let request = crate::multisample::Request {
        stamp: bank.fonts.session().stamp(),
        inputs: vec![folder.clone()],
        card: None,
        from_library: false,
    };
    frames(
        &mut bank,
        "Reading the files…",
        &|bank| request.clone().queue(&bank.fonts.ctx),
        &|_, texts| texts.iter().any(|text| text == "Create 1 preset"),
    );
    assert!(bank.texts().iter().any(|text| text.starts_with("4096 files")));
    let stamp = bank.fonts.session().stamp();
    frames(
        &mut bank,
        "Saving the presets",
        &|bank| bank.click("Create 1 preset"),
        &|bank, _| bank.fonts.session().stamp() != stamp,
    );
    let track = bank.fonts.track(5);
    let zones = bank.fonts.session().mosaic_zone_layout(track).unwrap();
    assert_eq!(zones.len(), 4096);
    let session = bank.fonts.session();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

fn multisample_note(key: u32) -> String {
    ndms_mcp::multisample_note_name(u8::try_from(key).unwrap())
}
