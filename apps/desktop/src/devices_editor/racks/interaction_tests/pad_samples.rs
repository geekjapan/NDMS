// SPDX-License-Identifier: AGPL-3.0-only
// Files, factory sounds and clips dropped on Drum Rack pads (F1621).

use std::path::PathBuf;

use super::*;
use crate::{Desktop, Workspace};

struct Pads {
    ctx: egui::Context,
    app: Desktop,
    track: TrackId,
    rack: DeviceId,
    dir: tempfile::TempDir,
}

impl Pads {
    fn new() -> Self {
        let ctx = test_context();
        let mut app = Desktop::empty(None, vec![]);
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":4}}]
            }))
            .unwrap();
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        app.device_editor.selected = Some(rack);
        Self {
            ctx,
            app,
            track,
            rack,
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn wav(&self, name: &str, level: f32) -> PathBuf {
        let path = self.dir.path().join(name);
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[level; 2]; 64],
        }
        .write_wav(&path)
        .unwrap();
        path
    }

    fn frame(
        &mut self,
        events: Vec<egui::Event>,
        files: &[PathBuf],
    ) -> Vec<egui::epaint::ClippedShape> {
        let session = &self.app.workspace.as_ref().unwrap().session;
        let editor = &mut self.app.device_editor;
        load(editor, session, self.track);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(760.0, 900.0),
            )),
            events,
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
        let output = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.show(ui, session, Some(self.track), &mut commands)
            });
        });
        assert!(commands.is_empty());
        output.shapes
    }

    fn drop_files(&mut self, pad: &str, files: &[PathBuf]) {
        let at = text_position(&self.frame(vec![], &[]), pad);
        self.frame(vec![egui::Event::PointerMoved(at)], files);
        self.settle();
    }

    fn settle(&mut self) {
        self.app.notice = None;
        self.app.tick_card_job(&self.ctx);
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while self.app.card_job.is_some() {
            assert!(std::time::Instant::now() < deadline);
            self.app.tick_card_job(&self.ctx);
            std::thread::yield_now();
        }
    }

    fn pads(&self) -> Vec<(i32, String, f32)> {
        let mut pads: Vec<_> = self
            .session()
            .rack_state(self.rack)
            .unwrap()
            .chains
            .iter()
            .map(|pad| {
                let sample = pad.sampler.as_ref().unwrap();
                assert_eq!(sample.root, pad.trigger);
                (pad.trigger, pad.name.clone(), sample.samples[0])
            })
            .collect();
        pads.sort_by_key(|pad| pad.0);
        pads
    }
}

fn pad(note: i32, name: &str, level: f32) -> (i32, String, f32) {
    (note, name.into(), level)
}

#[test]
fn f1621_files_fill_the_pads_that_follow_up_to_the_end_of_the_bank() {
    let mut test = Pads::new();
    let files = [
        test.wav("low.wav", 0.25),
        test.wav("mid.wav", 0.5),
        test.wav("high.wav", 0.75),
    ];
    let revision = test.session().stamp().revision;
    test.drop_files("D2", &files);
    assert_eq!(test.session().stamp().revision, revision + 1);
    let first = [
        pad(38, "low", 0.25),
        pad(39, "mid", 0.5),
        pad(40, "high", 0.75),
    ];
    assert_eq!(test.pads(), first);

    // Only two pads are left in the bank from the fifteenth one.
    let more = [
        test.wav("fifteen.wav", 0.25),
        test.wav("sixteen.wav", 0.5),
        test.wav("beyond.wav", 0.75),
    ];
    test.drop_files("D3", &more);
    let mut both = first.to_vec();
    both.extend([pad(50, "fifteen", 0.25), pad(51, "sixteen", 0.5)]);
    assert_eq!(test.pads(), both);

    // A file that cannot be read leaves its pad alone, and the drop says so.
    let broken = test.dir.path().join("broken.wav");
    std::fs::write(&broken, b"not audio").unwrap();
    test.drop_files("low", &[files[2].clone(), broken.clone(), files[0].clone()]);
    both[0] = pad(38, "high", 0.75);
    both[2] = pad(40, "low", 0.25);
    assert_eq!(test.pads(), both);
    let notice = &test.app.notice.as_ref().unwrap().message;
    assert!(notice.contains("could not be read"), "{notice}");

    let stamp = test.session().stamp();
    test.drop_files("mid", &[broken]);
    assert!(test.app.notice.as_ref().unwrap().error);
    assert_eq!(test.session().stamp(), stamp);
}

#[test]
fn f1621_a_factory_sound_keeps_its_catalogue_name_on_a_pad() {
    use crate::browser::kit_samples::{Drag, Sound};

    let mut test = Pads::new();
    let sound = Sound::find(std::path::Path::new("Nota Kits/Volta/Kick.wav")).unwrap();
    let to = text_position(&test.frame(vec![], &[]), "D2");
    let from = egui::pos2(20., 100.);
    test.frame(
        vec![egui::Event::PointerMoved(from), pointer_button(from, true)],
        &[],
    );
    let stamp = test.session().stamp();
    egui::DragAndDrop::set_payload(&test.ctx, Drag { sound, stamp });
    test.frame(
        vec![egui::Event::PointerMoved(to), pointer_button(to, false)],
        &[],
    );
    test.settle();
    let pads = test.pads();
    assert_eq!((pads[0].0, pads[0].1.as_str()), (38, "01 Kick"));
}
