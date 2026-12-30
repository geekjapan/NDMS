// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;

fn font(count: u16) -> Vec<u8> {
    fn chunk(tag: &[u8; 4], data: Vec<u8>) -> Vec<u8> {
        [
            tag.to_vec(),
            (data.len() as u32).to_le_bytes().to_vec(),
            data,
        ]
        .concat()
    }
    fn name(value: &str) -> Vec<u8> {
        let mut bytes = value.as_bytes().to_vec();
        bytes.resize(20, 0);
        bytes
    }
    fn words(data: &[u16]) -> Vec<u8> {
        data.iter().flat_map(|n| n.to_le_bytes()).collect()
    }
    let mut headers = Vec::new();
    let mut bags = Vec::new();
    let mut generators = Vec::new();
    for index in 0..=count {
        let label = match index {
            0 => "Bass".into(),
            1 => "Reed".into(),
            _ if index == count => "EOP".into(),
            _ => format!("Tone {index}"),
        };
        headers.extend(name(&label));
        headers.extend(words(&[5, index.saturating_sub(1), index]));
        headers.extend([0; 12]);
        bags.extend(words(&[2 * index, 0]));
        if index < count {
            let (lo, hi) = if index == 0 { (36, 48) } else { (60, 66) };
            generators.extend(words(&[43, lo | hi << 8, 41, 0]));
        }
    }
    generators.extend([0; 4]);
    let mut samples = name("Pulse");
    for value in [0u32, 2400, 0, 2400, 48_000] {
        samples.extend(value.to_le_bytes());
    }
    samples.extend([60, 0, 0, 0, 1, 0]);
    samples.extend(name("EOS"));
    samples.extend([0; 26]);
    let pdta = [
        b"pdta".to_vec(),
        chunk(b"phdr", headers),
        chunk(b"pbag", bags),
        chunk(b"pmod", vec![0; 10]),
        chunk(b"pgen", generators),
        chunk(
            b"inst",
            [name("Pulse"), words(&[0]), name("EOI"), words(&[1])].concat(),
        ),
        chunk(b"ibag", words(&[0, 0, 1, 0])),
        chunk(b"imod", vec![0; 10]),
        chunk(b"igen", words(&[53, 0, 0, 0])),
        chunk(b"shdr", samples),
    ]
    .concat();
    let pcm = (0..2400)
        .flat_map(|i| ((i as i16 % 48 - 24) * 256).to_le_bytes())
        .collect();
    chunk(
        b"RIFF",
        [
            b"sfbk".to_vec(),
            chunk(
                b"LIST",
                [b"INFO".to_vec(), chunk(b"ifil", vec![2, 0, 4, 0])].concat(),
            ),
            chunk(b"LIST", [b"sdta".to_vec(), chunk(b"smpl", pcm)].concat()),
            chunk(b"LIST", pdta),
        ]
        .concat(),
    )
}

impl Harness {
    fn press(&mut self, label: &str) {
        let pos = text_position(&self.render().shapes, label);
        self.click(pos);
    }

    fn pick(&mut self, current: &str, next: &str) {
        self.press(current);
        self.render();
        self.press(next);
        self.wait_for("Replace program");
        text_position(&self.render().shapes, next);
    }

    fn assert_range(&self, lo: u8, hi: u8) {
        assert_eq!(self.zones().len(), 1);
        assert_eq!(self.zones()[0].keys, [lo, hi]);
        let doc = self.session.document();
        for key in [lo - 1, lo, hi, hi + 1] {
            let mut manifest = doc.manifest().clone();
            manifest["tracks"][0]["midiClips"][0]["notes"][0]["pitch"] = json!(key);
            let pcm = rendered_pcm(&doc.with_manifest(manifest).unwrap());
            assert_eq!(
                pcm.iter().flatten().any(|s| s.abs() > 0.001),
                (lo..=hi).contains(&key),
                "key {key}"
            );
        }
    }
}

#[test]
fn f1273_sf2_duplicate_programs_switch_ranges_and_audio_in_one_edit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Two tones.sf2");
    let bytes = font(2);
    fs::write(&path, &bytes).unwrap();
    let mut h = Harness::new();
    let before = h.session.document().manifest().clone();
    h.import(vec![path.clone()]);
    h.wait_for("Replace program");
    h.pick("000:005 Bass", "000:005 Reed");
    assert_eq!(h.session.document().manifest(), &before);
    h.click_edit("Replace program");
    text_position(&h.render().shapes, "000:005 Reed");
    h.assert_range(60, 66);
    let reed = h.session.document().manifest().clone();
    let audio = rendered_pcm(h.session.document());
    h.pick("000:005 Reed", "000:005 Bass");
    h.click_edit("Replace program");
    h.assert_range(36, 48);
    let bass = h.session.document().manifest().clone();
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.session.document().manifest(), &reed);
    text_position(&h.render().shapes, "000:005 Reed");
    assert_eq!(rendered_pcm(h.session.document()), audio);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.session.document().manifest(), &bass);
    text_position(&h.render().shapes, "000:005 Bass");
    h.session.undo(h.session.stamp()).unwrap();
    let save = dir.path().join("Two.nota");
    ndms_storage::save_as(h.session.document(), &save).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let moved = dir.path().join("moved.sf2");
    fs::rename(path, &moved).unwrap();
    let mut reopened =
        Harness::with_session(ProjectSession::new(ProjectDocument::open(&save).unwrap()));
    text_position(&reopened.render().shapes, "000:005 Reed");
    assert_eq!(rendered_pcm(reopened.session.document()), audio);
    reopened.assert_range(60, 66);
    reopened.press("Reimport…");
    reopened
        .editor
        .mosaic
        .import
        .as_mut()
        .unwrap()
        .select_for_test(vec![moved]);
    reopened.wait_for("Replace program");
    text_position(&reopened.render().shapes, "000:005 Reed");
    reopened.pick("000:005 Reed", "000:005 Bass");
    reopened.press("Cancel");
    reopened.assert_range(60, 66);
}

#[test]
fn f1273_sfz_articulation_preserves_other_controllers_and_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Brushes.sfz");
    let include = dir.path().join("takes.inc");
    let wav = dir.path().join("tone.wav");
    fs::write(&source,"<control> label_cc110=Take set_cc110=25 set_cc1=100\n#define $cut 64\n#include \"takes.inc\"").unwrap();
    fs::write(&include,"<master> locc1=99 <group> hicc110=63 <region> sample=tone.wav lokey=52 hikey=54\n<group> locc110=$cut hicc110=127 <region> sample=tone.wav lokey=59 hikey=62 ampeg_sustain=25 tune_cc1=8").unwrap();
    synthetic_wav(&wav);
    let mut h = Harness::new();
    h.import(vec![source, include, wav]);
    h.wait_for("Replace program");
    h.click_edit("Replace program");
    h.assert_range(52, 54);
    let low = h.session.document().manifest().clone();
    h.pick("Take 0–63", "Take 64–127");
    text_position(&h.render().shapes, "cc110=64");
    h.click_edit("Replace program");
    h.assert_range(59, 62);
    let high = h.session.document().manifest().clone();
    let state = high["tracks"][0]["instrument"]["state"].as_str().unwrap();
    let program =
        ndms_instruments::mosaic_program_text(h.session.document().staged_plugin_bytes(state))
            .unwrap();
    assert!(program.contains("\nccs 1=100 110=64\n"));
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.session.document().manifest(), &low);
    text_position(&h.render().shapes, "Take 0–63");
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.session.document().manifest(), &high);
    let pcm = rendered_pcm(h.session.document());
    let save = tempfile::tempdir().unwrap();
    let path = save.path().join("Artic.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    drop(dir);
    let mut reopened =
        Harness::with_session(ProjectSession::new(ProjectDocument::open(&path).unwrap()));
    text_position(&reopened.render().shapes, "Take 64–127");
    assert_eq!(rendered_pcm(reopened.session.document()), pcm);
}

#[test]
fn f1273_sfz_imports_flac_and_mp3_and_names_the_missing_samples() {
    let dir = tempfile::tempdir().unwrap();
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/import/tests/fixtures");
    let mut paths = vec![dir.path().join("Mixed.sfz")];
    fs::write(
        &paths[0],
        "<region> sample=lost.wav key=59\n<region> sample=impulses.flac key=60\n\
         <region> sample=impulses.mp3 key=61\n<region> sample=broken.wav key=62\n",
    )
    .unwrap();
    for name in ["impulses.flac", "impulses.mp3"] {
        paths.push(dir.path().join(name));
        fs::copy(fixtures.join(name), dir.path().join(name)).unwrap();
    }
    paths.push(dir.path().join("broken.wav"));
    fs::write(&paths[3], "not audio").unwrap();
    let mut h = Harness::new();
    h.import(paths);
    h.wait_for("Replace program");
    text_position(
        &h.render().shapes,
        "Ready · 2 zones · 2 skipped\nMissing · 2 · lost.wav, broken.wav",
    );
    h.click_edit("Replace program");
    let zones: Vec<_> = h.zones().iter().map(|z| (z.file, z.keys[0])).collect();
    assert_eq!(zones, [(0, 60), (1, 61)]);
    text_position(&h.render().shapes, "Missing on import · 2");
}

#[test]
fn f1273_sf2_search_beyond_the_first_128_and_step_wrap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Bank.sf2");
    fs::write(&path, font(130)).unwrap();
    let mut h = Harness::new();
    h.import(vec![path]);
    h.wait_for("Replace program");
    h.press("000:005 Bass");
    h.render();
    h.render();
    let (panel, commands) = h.frame(vec![Event::Text("tOnE 129".into())]);
    assert!(commands.is_empty());
    text_position(&panel.shapes, "128:005 Tone 129");
    assert!(
        crate::devices_editor::tests::find_text_position(&panel.shapes, "000:005 Reed").is_none()
    );
    let (_, commands) = h.frame(vec![Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(commands.is_empty());
    h.wait_for("Replace program");
    text_position(&h.render().shapes, "128:005 Tone 129");
    h.press("›");
    h.wait_for("Replace program");
    text_position(&h.render().shapes, "000:005 Bass");
    h.press("‹");
    h.wait_for("Replace program");
    h.click_edit("Replace program");
    text_position(&h.render().shapes, "128:005 Tone 129");
    h.assert_range(60, 66);
}

#[test]
fn f1273_invalid_default_and_missing_alternate_leave_the_program_playable() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Only high.sfz");
    let wav = dir.path().join("high.wav");
    synthetic_wav(&wav);
    fs::write(
        &source,
        "<region> hicc64=31 sample=missing.wav key=61 <region> locc64=32 sample=high.wav key=60",
    )
    .unwrap();
    let mut h = Harness::new();
    h.import(vec![source, wav]);
    h.wait_for("Dismiss");
    h.pick("cc64 0–31", "cc64 32–127");
    h.click_edit("Replace program");
    let before = h.session.stamp();
    let pcm = rendered_pcm(h.session.document());
    assert!(pcm.iter().flatten().any(|v| v.abs() > 0.001));
    h.press("cc64 32–127");
    h.render();
    h.press("cc64 0–31");
    h.wait_for("Dismiss");
    h.press("Dismiss");
    text_position(&h.render().shapes, "cc64 32–127");
    assert_eq!(h.session.stamp(), before);
    assert_eq!(rendered_pcm(h.session.document()), pcm);
}

#[test]
fn f1273_local_picker_adds_one_selected_track_and_rejects_a_stale_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("Two.sf2");
    fs::write(&path, font(2)).unwrap();
    let ctx = test_context();
    let mut app = crate::Desktop::empty(None, vec![]);
    app.workspace = Some(crate::Workspace::new(ProjectDocument::new(), &ctx, false));
    let frame = |app: &mut crate::Desktop, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.))),
                events,
                ..Default::default()
            },
            |ctx| {
                app.mosaic_import_window(ctx);
            },
        )
    };
    let wait = |app: &mut crate::Desktop, label: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let output = frame(app, vec![]);
            if let Some(pos) =
                crate::devices_editor::tests::find_text_position(&output.shapes, label)
            {
                break pos;
            }
            assert!(std::time::Instant::now() < deadline, "Missing {label}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let click = |app: &mut crate::Desktop, label: &str| {
        wait(app, label);
        let pos = wait(app, label);
        frame(app, vec![Event::PointerMoved(pos), button(pos, true)]);
        frame(app, vec![button(pos, false)]);
    };
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.document().manifest().clone();
    let first = session.stamp();
    app.mosaic_import.open_local(first, path.clone(), false);
    wait(&mut app, "Add Mosaic track");
    click(&mut app, "000:005 Bass");
    click(&mut app, "000:005 Reed");
    wait(&mut app, "Add Mosaic track");
    wait(&mut app, "000:005 Reed");
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), first);
    click(&mut app, "Add Mosaic track");
    let workspace = app.workspace.as_mut().unwrap();
    let session = &mut workspace.session;
    let track = session.track_id(0).unwrap();
    assert!(session.track_id(1).is_none());
    assert_eq!(session.mosaic_zone_layout(track).unwrap()[0].keys, [60, 66]);
    let after = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    app.mosaic_import.open_local(session.stamp(), path, false);
    wait(&mut app, "Add Mosaic track");
    let session = &mut app.workspace.as_mut().unwrap().session;
    session.undo(session.stamp()).unwrap();
    let output = frame(&mut app, vec![]);
    assert!(
        crate::devices_editor::tests::find_text_position(&output.shapes, "Add Mosaic track")
            .is_none()
    );
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
}

#[test]
fn f1273_browser_drag_replaces_only_the_confirmed_card_and_checks_the_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("Two.sf2");
    fs::write(&path, font(2)).unwrap();
    let mut h = Harness::new();
    let before = h.session.document().manifest().clone();
    let drop_on_card = |h: &mut Harness, stamp| {
        let point = plot(&h.render()).center();
        h.frame(vec![Event::PointerMoved(point), button(point, true)]);
        egui::DragAndDrop::set_payload(
            &h.ctx,
            crate::browser::mosaic::Instrument::new(&path, stamp),
        );
        h.frame(vec![button(point, false)]);
    };
    let stamp = h.session.stamp();
    drop_on_card(
        &mut h,
        Stamp {
            revision: stamp.revision + 1,
            ..stamp
        },
    );
    text_position(&h.render().shapes, "Load files…");
    drop_on_card(&mut h, stamp);
    h.wait_for("Replace program");
    h.pick("000:005 Bass", "000:005 Reed");
    assert_eq!(h.session.document().manifest(), &before);
    h.click_edit("Replace program");
    assert!(h.session.track_id(1).is_none());
    h.assert_range(60, 66);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.session.document().manifest(), &before);
}

#[test]
fn f1631_a_factory_sound_replaces_the_program_at_once_and_keeps_the_card() {
    use crate::browser::kit_samples::{Drag, Sound};

    let sound = Sound::find(std::path::Path::new("Nota Kits/Volta/Kick.wav")).unwrap();
    let mut h = Harness::new();
    let before = h.session.document().manifest().clone();
    let release = |h: &mut Harness, stamp| {
        let point = plot(&h.render()).center();
        h.frame(vec![Event::PointerMoved(point), button(point, true)]);
        egui::DragAndDrop::set_payload(&h.ctx, Drag { sound, stamp });
        h.frame(vec![button(point, false)]);
    };
    let stamp = h.session.stamp();
    release(
        &mut h,
        Stamp {
            revision: stamp.revision + 1,
            ..stamp
        },
    );
    text_position(&h.render().shapes, "Load files…");

    release(&mut h, stamp);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let commands = loop {
        let commands = h.frame(vec![]).1;
        if !commands.is_empty() {
            break commands;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(commands.len(), 1);
    assert!(h.frame(vec![]).1.is_empty(), "loaded once");
    h.session.apply(stamp, &commands).unwrap();
    assert_eq!(h.session.stamp().revision, stamp.revision + 1);
    let [zone] = &h.zones()[..] else {
        panic!("one zone")
    };
    assert_eq!(
        (zone.root, zone.keys, zone.velocities),
        (60, [0, 127], [0, 127])
    );
    let layout = h.session.mosaic_layout(h.track).unwrap();
    assert_eq!(layout.name, "01 Kick");
    assert_eq!(layout.source_kind, "sample");
    let instrument =
        |h: &Harness| h.session.document().manifest()["tracks"][0]["instrument"].clone();
    assert_eq!(
        instrument(&h)["params"],
        before["tracks"][0]["instrument"]["params"]
    );
    assert!(
        rendered_pcm(h.session.document())
            .iter()
            .any(|frame| frame[0].abs() > 0.01)
    );
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.session.document().manifest(), &before);
}

#[test]
fn f1273_overlapping_cc_layers_can_be_selected_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Layered.sfz");
    let base = dir.path().join("Base.wav");
    let layer = dir.path().join("Layer.wav");
    fs::write(
        &source,
        "<control> label_cc12=Mix\n\
         <region> key=60 locc12=0 hicc12=127 sample=Base.wav\n\
         <region> key=60 locc12=64 hicc12=127 sample=Layer.wav",
    )
    .unwrap();
    synthetic_wav(&base);
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.1; 2]; 2400],
    }
    .write_wav(&layer)
    .unwrap();
    let mut h = Harness::new();
    h.import(vec![source, base, layer]);
    h.wait_for("Replace program");
    h.click_edit("Replace program");
    let single = rendered_pcm(h.session.document());
    assert_eq!(h.zones().len(), 1);
    h.pick("Mix 0–127", "Mix 64–127");
    h.click_edit("Replace program");
    assert_eq!(h.zones().len(), 2);
    let layered = rendered_pcm(h.session.document());
    assert!(
        layered
            .iter()
            .zip(&single)
            .any(|(a, b)| (a[0] - b[0]).abs() > 0.001)
    );
    h.pick("Mix 64–127", "Mix 0–127");
    h.click_edit("Replace program");
    assert_eq!(h.zones().len(), 1);
    assert_eq!(rendered_pcm(h.session.document()), single);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(rendered_pcm(h.session.document()), layered);
}

#[test]
fn f1273_reimport_by_bank_program_and_replace_a_pending_choice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Moved.sf2");
    fs::write(&path, font(3)).unwrap();
    let mut h = Harness::new();
    let old = PROGRAM.replace("mosaic 1\n", "mosaic 1\nsource sf2 C:\\Old\\Bank.sf2 1:5\n");
    let original = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.2; 2]; 2400],
        }),
        1,
    )
    .unwrap();
    let (preview, _) = h
        .session
        .preview_mosaic_program(
            h.session.stamp(),
            Some(h.track),
            "Old bank",
            &old,
            vec![original],
            &[],
        )
        .unwrap();
    h.session.commit_preview(preview).unwrap();
    let before = h.session.document().manifest().clone();
    text_position(&h.render().shapes, "Mosaic · Bank.sf2");
    h.press("Reimport…");
    h.editor
        .mosaic
        .import
        .as_mut()
        .unwrap()
        .select_for_test(vec![path]);
    h.wait_for("Replace program");
    text_position(&h.render().shapes, "001:005 Tone 2");
    let late = h
        .editor
        .mosaic
        .import
        .as_mut()
        .unwrap()
        .delay_preset_for_test(1);
    text_position(&h.render().shapes, "000:005 Reed");
    h.press("‹");
    late();
    h.wait_for("Replace program");
    text_position(&h.render().shapes, "000:005 Bass");
    assert_eq!(h.session.document().manifest(), &before);
    h.click_edit("Replace program");
    h.assert_range(36, 48);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.session.document().manifest(), &before);
}
