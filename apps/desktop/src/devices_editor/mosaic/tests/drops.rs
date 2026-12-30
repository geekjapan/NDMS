// SPDX-License-Identifier: AGPL-3.0-only
// Drops on the card follow MosaicInstrumentCard.cs:1228-1299 at ea4778c2.

use std::path::{Path, PathBuf};

use super::*;
use crate::browser::{BrowserAudio, mosaic::Folder};
use crate::multisample::{Card, Request};

/// Drops something on the middle of the card: a browser row, or files from another program.
fn drop_on_card(h: &mut Harness, rows: impl FnOnce(&Context), files: &[PathBuf]) {
    let point = plot(&h.render()).center();
    h.frame(vec![Event::PointerMoved(point), button(point, true)]);
    rows(&h.ctx);
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 1000.0))),
        events: vec![Event::PointerMoved(point), button(point, false)],
        dropped_files: files
            .iter()
            .map(|path| egui::DroppedFile {
                path: Some(path.clone()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let mut commands = Vec::new();
    h.editor.refresh(&h.session, Some(h.track));
    let _ = h.ctx.run(input, |ctx| {
        egui::SidePanel::right("device-test")
            .exact_width(248.0)
            .show(ctx, |ui| {
                h.editor.show(ui, &h.session, Some(h.track), &mut commands);
            });
    });
    assert!(commands.is_empty());
}

fn samples(dir: &Path, names: &[&str]) -> Vec<PathBuf> {
    let path = |name| {
        let path = dir.join(name);
        synthetic_wav(&path);
        path
    };
    names.iter().copied().map(path).collect()
}

#[test]
fn f1273_one_sample_dropped_on_the_card_plays_across_the_keyboard() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let paths = samples(&root, &["Reed_D#3 soft.wav", "Plain.wav"]);
    for from_browser in [true, false] {
        for (path, note) in paths.iter().zip([51, 60]) {
            let mut h = Harness::new();
            let before = h.session.document().manifest().clone();
            if from_browser {
                let row = BrowserAudio(path.clone());
                drop_on_card(&mut h, |ctx| egui::DragAndDrop::set_payload(ctx, row), &[]);
            } else {
                drop_on_card(&mut h, |_| {}, std::slice::from_ref(path));
            }
            // The card has a program, so it asks before it replaces it.
            h.wait_for("Replace program");
            assert_eq!(h.session.document().manifest(), &before);
            h.click_edit("Replace program");
            let zones = h.zones();
            assert_eq!(zones.len(), 1);
            assert_eq!(
                (zones[0].keys, zones[0].velocities, zones[0].root),
                ([0, 127], [0, 127], note)
            );
            assert!(Request::take(&h.ctx).is_none());
            h.session.undo(h.session.stamp()).unwrap();
            assert_eq!(h.session.document().manifest(), &before);
        }
    }
}

#[test]
fn f1273_one_sample_goes_straight_into_an_empty_mosaic() {
    let dir = tempfile::tempdir().unwrap();
    let paths = samples(&dir.path().canonicalize().unwrap(), &["Bell_A4.wav"]);
    let mut h = Harness::with_session(ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":17}}]
            }))
            .unwrap(),
    ));
    assert!(h.zones().is_empty());
    drop_on_card(&mut h, |_| {}, &paths);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let (_, commands) = h.frame(vec![]);
        if !commands.is_empty() {
            h.session.apply(h.session.stamp(), &commands).unwrap();
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.zones()[0].root, 69);
}

#[test]
fn f1273_several_samples_or_a_folder_open_the_mapping_first() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let paths = samples(&root, &["Reed_C3.wav", "Reed_C4.wav"]);
    let folder = root.join("Bank");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(root.join("notes.txt"), "text").unwrap();
    let mut h = Harness::new();
    let before = h.session.document().manifest().clone();
    let taken = |h: &mut Harness| {
        let request = Request::take(&h.ctx).expect("a request for the window");
        assert!(matches!(request.card, Some(Card::Track(track)) if track == h.track));
        assert_eq!(request.stamp, h.session.stamp());
        (request.inputs, request.from_library)
    };
    let mut dropped = paths.clone();
    dropped.push(root.join("notes.txt"));
    drop_on_card(&mut h, |_| {}, &dropped);
    assert_eq!(taken(&mut h), (paths, false));
    drop_on_card(&mut h, |_| {}, std::slice::from_ref(&folder));
    assert_eq!(taken(&mut h), (vec![folder.clone()], false));
    let row = Folder(folder.clone());
    drop_on_card(&mut h, |ctx| egui::DragAndDrop::set_payload(ctx, row), &[]);
    assert_eq!(taken(&mut h), (vec![folder], true));
    drop_on_card(&mut h, |_| {}, &[root.join("notes.txt")]);
    assert!(Request::take(&h.ctx).is_none());
    assert_eq!(h.session.document().manifest(), &before);
}
