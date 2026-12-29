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
