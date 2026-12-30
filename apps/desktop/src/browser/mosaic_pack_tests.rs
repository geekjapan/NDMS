// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;
use std::time::{Duration, Instant};

use super::*;

fn tone(path: &Path, hz: f64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let sample = |i: usize| (0.4 * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin()) as f32;
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: (0..24_000).map(|i| [sample(i); 2]).collect(),
    }
    .write_wav(path)
    .unwrap();
}

/// An SFZ pack, a pack of named notes, one that cannot be read, and a folder that is no pack.
fn packs(samples: &Path) {
    let downloaded = samples.join("Downloaded");
    let harbor = downloaded.join("Harbor Keys");
    tone(&harbor.join("Audio/Key.wav"), 261.63);
    std::fs::write(harbor.join(".nota-pack"), "harbor-keys").unwrap();
    std::fs::write(
        harbor.join("main.sfz"),
        "<region> sample=Audio/Key.wav key=61",
    )
    .unwrap();
    let bars = downloaded.join("bars and bells");
    for (name, hz) in [("bell_c4", 261.63), ("bell_g4", 392.0)] {
        tone(&bars.join(format!("{name}.wav")), hz);
        tone(
            &bars.join(format!("{}.wav", name.replace("bell", "bar"))),
            hz,
        );
    }
    std::fs::write(bars.join(".nota-pack"), "bars-and-bells").unwrap();
    let broken = downloaded.join("Broken");
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(".nota-pack"), "broken").unwrap();
    let oversized = std::fs::File::create(broken.join("main.sfz")).unwrap();
    oversized.set_len(5 * 1024 * 1024).unwrap();
    let loose = downloaded.join("Loose");
    std::fs::create_dir(&loose).unwrap();
    std::fs::write(
        loose.join("main.sfz"),
        "<region> sample=../Harbor Keys/Audio/Key.wav",
    )
    .unwrap();
}

fn files(root: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let data = path.metadata().unwrap();
            if data.is_dir() {
                folders.push(path.clone());
            }
            found.push((path, data.len(), data.modified().unwrap()));
        }
    }
    found.sort();
    found
}

struct Studio {
    ctx: egui::Context,
    browser: BrowserState,
    session: ProjectSession,
    selected: Option<ndms_session::TrackId>,
    edits: Option<device_drop::Plan>,
}

impl Studio {
    fn new(samples: &Path) -> Self {
        let ctx = context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut browser = BrowserState {
            tab: Tab::Instruments,
            ..Default::default()
        };
        browser.approve_folder(&ctx, samples).unwrap();
        Self {
            ctx,
            browser,
            session: ProjectSession::new(ProjectDocument::new()),
            selected: None,
            edits: None,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let mut raw = input(events, 520.0);
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(520.0, 1850.0)));
        let output = self.ctx.clone().run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let edits = self.browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session: &self.session,
                        selected_track: self.selected,
                        plugins: &[],
                        plugin_visibility: &Default::default(),
                        master_selected: false,
                        blocked: false,
                    },
                    0.0,
                );
                assert!(edits.is_empty());
            });
        });
        if let Some(request) = device_drop::Request::take(&self.ctx) {
            let plan = request.plan(&self.session).unwrap();
            self.session
                .apply_manual(plan.stamp, &plan.commands)
                .unwrap();
            self.edits = Some(plan);
        }
        output
    }

    fn wait(&mut self, what: &str, done: impl Fn(&mut Self, &egui::FullOutput) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let output = self.frame(Vec::new());
            if done(self, &output) {
                return;
            }
            assert!(Instant::now() < deadline, "no {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn click(&mut self, label: &str) -> egui::FullOutput {
        let output = self.frame(Vec::new());
        self.frame(vec![click(&output, label)]);
        self.frame(Vec::new())
    }

    fn open(&mut self) {
        self.wait("Mosaic", |_, output| {
            text_position(output, "Mosaic").is_some()
        });
        self.click("Expand Mosaic presets");
        self.wait("packs", |_, output| {
            text_position(output, "Packs").is_some()
        });
    }

    fn y(&mut self, label: &str) -> Option<f32> {
        let output = self.frame(Vec::new());
        text_position(&output, label).map(|position| position.y)
    }
}

/// BrowserViewModel.cs:447-464, MosaicLibrary.cs:167-194 and 272-300.
#[test]
fn f1273_installed_packs_are_listed_under_mosaic_and_load_without_a_file_being_written() {
    let dir = tempfile::tempdir().unwrap();
    let samples = dir.path().canonicalize().unwrap().join("Samples");
    packs(&samples);
    let before = files(&samples);
    let mut studio = Studio::new(&samples);
    studio.open();
    assert_eq!(studio.y("Harbor Keys"), None);
    studio.click("Packs");
    let packs = studio.y("Packs").unwrap();
    let bars = studio.y("bars and bells").unwrap();
    let harbor = studio.y("Harbor Keys").unwrap();
    assert!(packs < bars && bars < harbor);
    for absent in ["Broken", "Loose", "Bar", "Bell"] {
        assert_eq!(studio.y(absent), None, "{absent}");
    }
    studio.click("bars and bells");
    let [bar, bell] = ["Bar", "Bell"].map(|name| studio.y(name).unwrap());
    assert!(bars < bar && bar < bell && bell < studio.y("Harbor Keys").unwrap());

    let empty = studio.session.document().manifest().clone();
    studio.click("Bell");
    studio.wait("track", |studio, _| studio.edits.is_some());
    let plan = studio.edits.take().unwrap();
    assert!(plan.confirmation.is_none());
    let track = plan.created_track.unwrap();
    let zones = studio.session.mosaic_zone_layout(track).unwrap();
    assert_eq!(zones.len(), 2);
    let state = ndms_session::preset::state(&studio.session, track, DeviceKind::Instrument, 0);
    assert_eq!(state.name, "Bell");
    assert!(!state.modified);
    studio.session.undo(studio.session.stamp()).unwrap();
    assert_eq!(studio.session.document().manifest(), &empty);
    studio.session.redo(studio.session.stamp()).unwrap();
    assert_eq!(studio.session.mosaic_zone_layout(track).unwrap().len(), 2);

    // The project holds its own copy of the samples.
    let saved = dir.path().join("Saved.nota");
    ndms_storage::save_as(studio.session.document(), &saved).unwrap();
    std::fs::rename(&samples, dir.path().join("Moved")).unwrap();
    let opened = ProjectSession::new(ProjectDocument::open(&saved).unwrap());
    let track = opened.track_id(0).unwrap();
    for zone in 0..2 {
        let sample = opened.command_snapshot().mosaic_zone_sample(track, zone);
        assert!(sample.unwrap().is_some());
    }
    std::fs::rename(dir.path().join("Moved"), &samples).unwrap();
    assert_eq!(files(&samples), before);

    language_tests::japanese().share(&studio.ctx);
    assert!(studio.y("パック").is_some());
}

/// The zones of a sample that is gone stay out, as in main's MCP path.
#[test]
fn f1273_a_pack_that_lost_a_sample_loads_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let samples = dir.path().canonicalize().unwrap().join("Samples");
    packs(&samples);
    let mut studio = Studio::new(&samples);
    studio.open();
    studio.click("Packs");
    studio.click("bars and bells");
    let bells = ["bell_c4.wav", "bell_g4.wav"];
    let [low, high] = bells.map(|name| samples.join("Downloaded/bars and bells").join(name));
    std::fs::remove_file(high).unwrap();
    studio.click("Bell");
    studio.wait("track", |studio, _| studio.edits.is_some());
    let track = studio.edits.take().unwrap().created_track.unwrap();
    assert_eq!(studio.session.mosaic_zone_layout(track).unwrap().len(), 1);

    std::fs::remove_file(low).unwrap();
    let before = studio.session.stamp();
    let bell = studio.browser.devices.packs.find("Bell").unwrap();
    let error = bell.prepare(&|| false).err().unwrap();
    assert!(error.starts_with("Could not read the samples of this pack"));
    assert_eq!(studio.session.stamp(), before);
}

#[test]
fn f1273_search_reaches_pack_presets_and_the_preview_plays_the_pack() {
    let dir = tempfile::tempdir().unwrap();
    let samples = dir.path().canonicalize().unwrap().join("Samples");
    packs(&samples);
    let mut studio = Studio::new(&samples);
    studio.browser.devices.query = "harbor".into();
    studio.wait("hit", |_, output| {
        text_position(output, "Harbor Keys").is_some()
    });
    assert!(studio.y("Mosaic").is_some());
    assert_eq!(studio.y("bars and bells"), None);
    assert_eq!(studio.y("Felt Piano"), None);

    let play = |name: &str| {
        let pack = studio.browser.devices.packs.find(name).unwrap();
        let preview = audition::rows::Item::Pack(pack).preview(&[]).unwrap();
        audition::Plan::new(preview, Default::default(), None).render(&Default::default())
    };
    let bell = play("Bell").unwrap().frames;
    let peak = bell.iter().flatten().fold(0.0_f32, |a, b| a.max(b.abs()));
    assert!(peak > 0.01, "{peak}");
    // This pack has one key, and the phrase does not press it. The stock piano would sound.
    let silent = play("Harbor Keys").unwrap_err();
    assert_eq!(silent, "This device or preset produced no preview audio.");
}

#[test]
fn f1273_a_pack_preset_replaces_the_sound_of_a_mosaic_and_fills_a_rack_chain() {
    let dir = tempfile::tempdir().unwrap();
    let samples = dir.path().canonicalize().unwrap().join("Samples");
    packs(&samples);
    let mut studio = Studio::new(&samples);
    studio.open();
    let pack = studio.browser.devices.packs.find("Harbor Keys").unwrap();
    for kind in [17, 3] {
        studio.session = ProjectSession::new(ProjectDocument::new());
        let session = &mut studio.session;
        session
            .apply_manual(session.stamp(), &[Command::CreateInstrumentTrack { kind }])
            .unwrap();
        let track = session.track_id(0).unwrap();
        let before = session.document().manifest().clone();
        device_drop::Source::Pack(pack.clone()).queue(
            &studio.ctx,
            session.stamp(),
            device_drop::Target::track(track),
        );
        studio.wait("drop", |studio, _| studio.edits.is_some());
        studio.edits = None;
        let session = &mut studio.session;
        if kind == 17 {
            assert_eq!(session.mosaic_zone_layout(track).unwrap()[0].keys, [61, 61]);
        } else {
            let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
            let chains = session.rack_state(rack).unwrap().chains;
            assert_eq!(chains.last().unwrap().instrument.kind, 17);
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn f1273_the_list_follows_the_installed_packs_and_the_chosen_folder() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let samples = base.join("Samples");
    packs(&samples);
    let mut studio = Studio::new(&samples);
    studio.open();
    let new = samples.join("Downloaded/New Pack");
    tone(&new.join("Key.wav"), 261.63);
    std::fs::write(new.join(".nota-pack"), "new-pack").unwrap();
    std::fs::write(new.join("New.sfz"), "<region> sample=Key.wav key=60").unwrap();
    assert!(studio.browser.devices.packs.find("New Pack").is_none());
    let ctx = studio.ctx.clone();
    studio
        .browser
        .refresh_sample_packs(&ctx, [new.clone()].into());
    studio.wait("new pack", |studio, _| {
        studio.browser.devices.packs.find("New Pack").is_some()
    });
    assert!(studio.browser.devices.packs.find("Harbor Keys").is_some());

    // A folder that is no longer approved gives nothing, and its presets go at once.
    studio.browser.preferences.roots.clear();
    studio.browser.preferences.default_folder = None;
    let output = studio.frame(Vec::new());
    assert!(text_position(&output, "Packs").is_none());
    assert!(studio.browser.devices.packs.find("Harbor Keys").is_none());
}

/// Saves a preset as the Create multisample window does, with one key for each reference.
fn saved(state: &Path, folder: &str, name: &str, source: &str, references: &[String]) {
    let folder = state.join("Mosaic Packs").join(folder);
    std::fs::create_dir_all(&folder).unwrap();
    let mut program = format!(
        "mosaic 1\nname {}\nsource {source}\ngroup\n",
        ndms_mcp::mosaic_escape(name)
    );
    for (index, reference) in references.iter().enumerate() {
        let (file, key) = (ndms_mcp::mosaic_escape(reference), 60 + index);
        program += &format!("file {file}\nzone f={index} root={key} klo={key} khi={key}\n");
    }
    let document = serde_json::json!({
        "FormatVersion": 1, "DisplayName": name, "Type": "builtin-instrument",
        "DeviceName": "Nota Mosaic", "BuiltinKind": 17, "Params": [],
        "NamedParams": {"volume": 0.25}, "MosaicProgram": program,
        "PluginId": "", "StateBase64": "",
    });
    let file = folder.join(format!("{name}.notapreset"));
    std::fs::write(file, document.to_string()).unwrap();
}

/// BrowserViewModel.cs:444-461 and MosaicLibrary.cs:167-194.
#[test]
fn f1760_created_multisamples_are_listed_beside_the_packs_with_their_kind() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (samples, state) = (base.join("Samples"), base.join("state"));
    packs(&samples);
    let bells = "samples:Downloaded/bars and bells/";
    let low = format!("{bells}bell_c4.wav");
    let high = samples.join("Downloaded/bars and bells/bell_g4.wav");
    let high = high.to_str().unwrap().to_owned();
    saved(
        &state,
        "Carillon",
        "tower",
        "folder bells",
        &[low.clone(), high],
    );
    saved(&state, "Carillon", "Chapel", "sfz bells.sfz", &[low]);
    std::fs::write(state.join("Mosaic Packs/Carillon/broken.notapreset"), "{").unwrap();
    std::fs::write(state.join("Mosaic Packs/Carillon/notes.txt"), "{}").unwrap();
    std::fs::create_dir(state.join("Mosaic Packs/Empty")).unwrap();

    let mut studio = Studio::new(&samples);
    studio.browser.state_root = Some(state);
    studio.open();
    studio.click("Packs");
    let [bars, carillon, harbor] =
        ["bars and bells", "Carillon", "Harbor Keys"].map(|name| studio.y(name).unwrap());
    assert!(bars < carillon && carillon < harbor);
    assert_eq!(studio.y("Empty"), None);
    assert_eq!(studio.y("broken"), None);
    assert_eq!((studio.y("sfz"), studio.y("multi")), (None, None));
    studio.click("Carillon");
    let [chapel, tower] = ["Chapel", "tower"].map(|name| studio.y(name).unwrap());
    let [sfz, multi] = ["sfz", "multi"].map(|name| studio.y(name).unwrap());
    assert!(chapel < tower);
    assert!((chapel - sfz).abs() < 4.0 && (tower - multi).abs() < 4.0);

    studio.click("tower");
    studio.wait("track", |studio, _| studio.edits.is_some());
    let track = studio.edits.take().unwrap().created_track.unwrap();
    let zones = studio.session.mosaic_zone_layout(track).unwrap();
    assert_eq!(
        zones.iter().map(|zone| zone.root).collect::<Vec<_>>(),
        [60, 61]
    );
    let values = ndms_instruments::read_parameter_values(
        studio.session.document(),
        &studio.session.document().manifest()["tracks"][0]["instrument"],
    )
    .unwrap();
    assert!(values.contains(&0.25));
}

/// A preset names its samples by path. Only the approved folders are read for it.
#[test]
fn f1760_a_created_multisample_reads_only_the_approved_folders() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (samples, state) = (base.join("Samples"), base.join("state"));
    packs(&samples);
    tone(&base.join("Elsewhere/Private.wav"), 261.63);
    let inside = "samples:Downloaded/bars and bells/bell_c4.wav".to_owned();
    let outside = base
        .join("Elsewhere/Private.wav")
        .to_str()
        .unwrap()
        .to_owned();
    saved(
        &state,
        "Mixed",
        "Far",
        "folder x",
        &[inside.clone(), outside],
    );
    let above = "samples:../Elsewhere/Private.wav".to_owned();
    saved(
        &state,
        "Mixed",
        "Above",
        "folder x",
        &[inside.clone(), above],
    );
    #[cfg(unix)]
    {
        let link = samples.join("Linked");
        std::os::unix::fs::symlink(base.join("Elsewhere"), link).unwrap();
        let linked = "samples:Linked/Private.wav".to_owned();
        saved(
            &state,
            "Mixed",
            "Linked",
            "folder x",
            &[inside.clone(), linked],
        );
        std::os::unix::fs::symlink(
            state.join("Mosaic Packs/Mixed"),
            state.join("Mosaic Packs/Alias"),
        )
        .unwrap();
    }
    saved(
        &state,
        "Mixed",
        "Gone",
        "folder x",
        &[inside, "samples:gone.wav".into()],
    );

    let mut studio = Studio::new(&samples);
    studio.browser.state_root = Some(state);
    studio.open();
    studio.click("Packs");
    assert_eq!(studio.y("Alias"), None);
    let find = |studio: &Studio, name: &str| studio.browser.devices.packs.find(name).unwrap();
    let refused = if cfg!(unix) {
        &["Far", "Above", "Linked"][..]
    } else {
        &["Far", "Above"]
    };
    for name in refused {
        let error = find(&studio, name).prepare(&|| false).err().unwrap();
        assert!(
            error.contains("outside the sample folders"),
            "{name}: {error}"
        );
    }
    // One that is gone leaves its zones out, as Nota does.
    assert!(find(&studio, "Gone").prepare(&|| false).is_ok());

    // The list follows the approved folders.
    let elsewhere = base.join("Elsewhere");
    studio
        .browser
        .approve_folder(&studio.ctx, &elsewhere)
        .unwrap();
    studio.wait("approval", |studio, _| {
        let far = studio.browser.devices.packs.find("Far");
        far.is_some_and(|far| far.prepare(&|| false).is_ok())
    });
}

#[test]
fn f1760_presets_in_another_mosaic_packs_folder_appear_in_packs_and_card() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let samples = base.join("Samples");
    let state = base.join("State");
    let other_packs = base.join("CustomMosaicPacks");
    fs::create_dir(&samples).unwrap();
    fs::create_dir(&state).unwrap();
    fs::create_dir(&other_packs).unwrap();
    tone(&samples.join("Bell_C4.wav"), 261.63);
    // Write a preset into an alternate Mosaic Packs folder (not under state/Mosaic Packs).
    let folder = other_packs.join("ExternalPack");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("Brass.notapreset"),
        json!({
            "FormatVersion": 1,
            "DisplayName": "Brass",
            "Type": "builtin-instrument",
            "BuiltinKind": 17,
            "MosaicProgram": "mosaic 1\nfile samples:Bell_C4.wav\ngroup\nzone f=0 root=60 klo=0 khi=127\n",
        })
        .to_string(),
    )
    .unwrap();

    let mut studio = Studio::new(&samples);
    studio.browser.state_root = Some(state);
    studio
        .browser
        .set_extra_mosaic_packs_folder(Some(other_packs));
    studio.open();
    studio.click("Packs");
    studio.wait("alternate Mosaic Packs preset", |studio, _| {
        studio.browser.devices.packs.find("Brass").is_some()
    });
    let preset = studio.browser.devices.packs.find("Brass").unwrap();
    assert_eq!(preset.label(), "ExternalPack / Brass");
    assert!(preset.prepare(&|| false).is_ok());
}
