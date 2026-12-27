// SPDX-License-Identifier: AGPL-3.0-only

use std::{thread, time::Instant};

use ndms_media::Audio;

use super::*;
use crate::Desktop;

#[test]
fn audio_insert_shows_background_progress_until_worker_is_committed() {
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("sample.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 2048],
    }
    .write_wav(&path)
    .unwrap();
    let workspace = app.workspace.as_ref().unwrap();
    let track = workspace.session.track_id(1).unwrap();
    let destination = app
        .browser
        .destination(&workspace.session, Some(track), 0.0)
        .unwrap();
    app.browser
        .prepare(
            &ctx,
            &workspace.session,
            path,
            false,
            Intent::Insert(destination),
        )
        .unwrap();

    let draw = |app: &mut Desktop| {
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.show_audio_import_progress(ui, 260.0);
            });
        });
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Importing audio…")
        })
    };
    assert!(draw(&mut app));
    assert!(ctx.memory(|memory| memory.top_modal_layer().is_none()));

    let deadline = Instant::now() + Duration::from_secs(3);
    while app.browser.importing_audio() {
        assert!(Instant::now() < deadline);
        app.poll_panels(&ctx);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(!draw(&mut app));
    let session = &app.workspace.as_ref().unwrap().session;
    let clip = &session.document().manifest()["tracks"][1]["audioClips"][0];
    assert_eq!(clip["name"], "sample");
    assert!(session.is_dirty());
}
