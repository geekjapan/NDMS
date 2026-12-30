// SPDX-License-Identifier: AGPL-3.0-only
// Backdrop framing follows Nota PluginPreviewBackdrop.cs (ea4778c2).
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::VecDeque,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
};

use eframe::egui::{self, Color32, ColorImage, Rect, Shape, TextureHandle, Ui, pos2};
use image::{DynamicImage, ImageDecoder, codecs::jpeg::JpegDecoder};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceId, ProjectSession, read_hosted_plugin_preview};

use crate::theme;

const CACHE_ENTRIES: usize = 32;
const MAX_JPEG_BYTES: usize = 4 * 1024 * 1024;
const MAX_SIDE: u32 = 4096;
const MAX_PIXELS: u32 = 4 * 1024 * 1024;
const TEXTURE_SIDE: u32 = 640;

#[derive(PartialEq, Eq)]
struct PictureKey {
    generation: u64,
    root: PathBuf,
    device: DeviceId,
    reference: String,
}

impl PictureKey {
    fn in_project(&self, generation: u64, root: &Path) -> bool {
        self.generation == generation && self.root == root
    }
}

type Load = (
    PictureKey,
    Arc<ProjectDocument>,
    egui::Context,
    egui::ViewportId,
);
type Loaded = (PictureKey, Option<ColorImage>);

struct Worker {
    send: mpsc::SyncSender<Load>,
    receive: mpsc::Receiver<Loaded>,
    pending: bool,
}

impl Worker {
    fn start() -> Option<Self> {
        let (send, jobs) = mpsc::sync_channel::<Load>(1);
        let (results, receive) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("plugin-picture".into())
            .spawn(move || {
                while let Ok((key, document, ctx, viewport)) = jobs.recv() {
                    let bytes = read_hosted_plugin_preview(&document, &key.reference);
                    drop(document);
                    let image = bytes
                        .and_then(|bytes| decode(&bytes, MAX_SIDE, MAX_PIXELS))
                        .map(thumbnail);
                    if results.send((key, image)).is_err() {
                        break;
                    }
                    ctx.request_repaint_of(viewport);
                }
            })
            .ok()?;
        Some(Self {
            send,
            receive,
            pending: false,
        })
    }
}

struct Entry {
    key: PictureKey,
    texture: Option<TextureHandle>,
    last_visible: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: VecDeque<Entry>,
    worker: Option<Worker>,
}

impl Cache {
    fn texture(
        &mut self,
        ctx: &egui::Context,
        session: &ProjectSession,
        device: DeviceId,
        reference: &str,
    ) -> Option<&TextureHandle> {
        let generation = session.stamp().generation;
        let root = session.document().root();
        let frame = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
        self.entries
            .retain(|entry| entry.key.in_project(generation, root));

        if let Some(worker) = &mut self.worker {
            match worker.receive.try_recv() {
                Ok((key, image)) => {
                    worker.pending = false;
                    if key.in_project(generation, root) {
                        if self.entries.len() == CACHE_ENTRIES {
                            self.entries.pop_front();
                        }
                        self.entries.push_back(Entry {
                            key,
                            texture: image.map(|image| {
                                ctx.load_texture(
                                    "plugin preview",
                                    image,
                                    egui::TextureOptions::LINEAR,
                                )
                            }),
                            last_visible: frame,
                        });
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.worker = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.key.device == device && entry.key.reference == reference)
        {
            let mut entry = self.entries.remove(index)?;
            entry.last_visible = frame;
            self.entries.push_back(entry);
            return self.entries.back()?.texture.as_ref();
        }

        // An overflow card can use an offscreen slot without reloading all visible cards.
        if self.entries.len() == CACHE_ENTRIES
            && self.entries.front()?.last_visible >= frame.saturating_sub(1)
        {
            return None;
        }

        if self.worker.is_none() {
            self.worker = Worker::start();
        }
        let worker = self.worker.as_mut()?;
        if !worker.pending {
            let key = PictureKey {
                generation,
                root: root.to_owned(),
                device,
                reference: reference.to_owned(),
            };
            let document = session.document_identity().upgrade()?;
            worker.pending = worker
                .send
                .try_send((key, document, ctx.clone(), ctx.viewport_id()))
                .is_ok();
        }
        None
    }
}

pub(super) struct Backdrop<'a> {
    reference: &'a str,
    start: egui::Pos2,
    right: f32,
    layer: egui::layers::ShapeIdx,
}

impl<'a> Backdrop<'a> {
    pub(super) fn begin(ui: &Ui, reference: Option<&'a str>) -> Option<Self> {
        let reference = reference.filter(|value| !value.is_empty() && value.len() <= 4096)?;
        ui.is_visible().then(|| {
            let start = ui.next_widget_position();
            Self {
                reference,
                start,
                right: start.x + ui.available_width(),
                layer: ui.painter().add(Shape::Noop),
            }
        })
    }

    pub(super) fn bottom(&self, ui: &Ui) -> f32 {
        ui.next_widget_position().y - ui.spacing().item_spacing.y
    }

    pub(super) fn paint(
        self,
        ui: &Ui,
        cache: &mut Cache,
        session: &ProjectSession,
        device: DeviceId,
        bottom: f32,
    ) {
        let right = if self.right.is_finite() {
            self.right
        } else {
            ui.min_rect().max.x
        };
        let bounds = Rect::from_min_max(self.start, pos2(right, bottom));
        if !bounds.is_positive() || !ui.is_rect_visible(bounds) {
            return;
        }
        let Some(texture) = cache.texture(ui.ctx(), session, device, self.reference) else {
            return;
        };
        let mut mesh = egui::Mesh::with_texture(texture.id());
        mesh.add_rect_with_uv(
            bounds,
            cover_uv(bounds, texture.size_vec2()),
            Color32::WHITE,
        );
        let shape = Shape::Vec(vec![
            Shape::mesh(mesh),
            Shape::rect_filled(bounds, 0.0, wash(theme::role("DeviceSection"))), // NotaPalette.cs:468
        ]);
        ui.painter().set(self.layer, shape);
    }
}

fn cover_uv(bounds: Rect, image_size: egui::Vec2) -> Rect {
    let scale = (bounds.width() / image_size.x).max(bounds.height() / image_size.y);
    let visible = (bounds.size() / (image_size * scale)).min(egui::Vec2::splat(1.0));
    Rect::from_min_size(pos2((1.0 - visible.x) * 0.5, 0.0), visible)
}

fn wash(surface: Color32) -> Color32 {
    Color32::from_rgba_unmultiplied(surface.r(), surface.g(), surface.b(), 224)
}

fn decode(bytes: &[u8], max_side: u32, max_pixels: u32) -> Option<DynamicImage> {
    if !(5..=MAX_JPEG_BYTES).contains(&bytes.len())
        || !bytes.starts_with(&[0xff, 0xd8, 0xff])
        || !bytes.ends_with(&[0xff, 0xd9])
    {
        return None;
    }
    let mut decoder = JpegDecoder::new(Cursor::new(bytes)).ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > max_side
        || height > max_side
        || u64::from(width) * u64::from(height) > u64::from(max_pixels)
    {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_side);
    limits.max_image_height = Some(max_side);
    limits.max_alloc = Some(u64::from(max_pixels) * 4);
    decoder.set_limits(limits).ok()?;
    DynamicImage::from_decoder(decoder).ok()
}

fn thumbnail(image: DynamicImage) -> ColorImage {
    let image = if image.width().max(image.height()) > TEXTURE_SIDE {
        image.thumbnail(TEXTURE_SIDE, TEXTURE_SIDE)
    } else {
        image
    }
    .into_rgba8();
    ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    )
}

pub(super) fn valid_capture(bytes: &[u8]) -> bool {
    bytes.len() <= 48 * 1024 && decode(bytes, 512, 512 * 512).is_some()
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{Duration, Instant},
    };

    use eframe::egui::vec2;
    use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};
    use ndms_session::DeviceKind;

    use super::super::{Card, PluginInspector};
    use super::*;

    fn jpeg(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut rgb = color.repeat((width * height) as usize);
        for row in (1..height as usize).step_by(2) {
            let start = row * width as usize * 3;
            rgb[start..start + width as usize * 3].rotate_left(1);
        }
        JpegEncoder::new(&mut bytes)
            .encode(&rgb, width, height, ExtendedColorType::Rgb8)
            .unwrap();
        bytes
    }

    fn sidecar_colors(color: [u8; 3]) -> (tempfile::TempDir, ProjectDocument) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("project.json"),
            serde_json::json!({
                "formatVersion": 39,
                "tracks": [{
                    "type": 1,
                    "devices": [{
                        "builtinKind": -1,
                        "pluginId": ndms_plugins::PluginId::Vst3(*b"NDMSTESTGAINV3T1"),
                        "preview": "legacy.bin",
                    }]
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(dir.path().join("legacy.bin"), jpeg(48, 32, color)).unwrap();
        let document = ProjectDocument::open(dir.path()).unwrap();
        (dir, document)
    }

    fn device(session: &ProjectSession) -> DeviceId {
        session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap()
    }

    #[test]
    fn valid_jpeg_and_bounded_capture_dimensions() {
        let jpeg_small = jpeg(512, 7, [200, 0, 40]);
        let decoded = decode(&jpeg_small, MAX_SIDE, MAX_PIXELS).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (512, 7));
        assert!(valid_capture(&jpeg_small));
        assert!(decode(&jpeg_small, MAX_SIDE, 512 * 7 - 1).is_none());
        assert!(!valid_capture(&jpeg(513, 8, [200, 0, 40])));
        assert!(!valid_capture(&jpeg(8, 513, [200, 0, 40])));
        assert!(!valid_capture(&jpeg_small[..jpeg_small.len() - 2]));
        assert!(!valid_capture(b"\xff\xd8\xff\x01\xff\xd9"));

        let mut oversize = jpeg(8, 8, [20, 180, 40]);
        let sof = oversize
            .windows(2)
            .position(|bytes| bytes == [0xff, 0xc0])
            .unwrap();
        oversize[sof + 5..sof + 9].copy_from_slice(&[0x10, 0x00, 0x10, 0x00]);
        assert!(decode(&oversize, MAX_SIDE, MAX_PIXELS).is_none());
        let mut large_bytes = jpeg_small.clone();
        large_bytes.splice(2..2, std::iter::repeat_n(0xff, 48 * 1024));
        assert!(!valid_capture(&large_bytes));
    }

    #[test]
    fn replacement_ignores_a_queued_old_picture_with_the_same_reference_and_device() {
        let (dir, document) = sidecar_colors([200, 0, 20]);
        let mut session = ProjectSession::new(document.clone());
        let device = device(&session);
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        assert!(
            cache
                .texture(&ctx, &session, device, "legacy.bin")
                .is_none()
        );

        let worker = cache.worker.as_mut().unwrap();
        let old = worker.receive.recv_timeout(Duration::from_secs(3)).unwrap();
        let (replay, receive) = mpsc::sync_channel(1);
        replay.send(old).unwrap();
        worker.receive = receive;

        fs::write(dir.path().join("legacy.bin"), jpeg(48, 32, [0, 200, 20])).unwrap();
        session.replace(document);
        assert!(
            cache
                .texture(&ctx, &session, device, "legacy.bin")
                .is_none()
        );
    }

    #[test]
    fn covers_exact_bounds_with_a_top_center_crop() {
        let bounds = Rect::from_min_size(pos2(19.0, 21.0), vec2(100.0, 100.0));
        assert_eq!(
            cover_uv(bounds, vec2(400.0, 200.0)),
            Rect::from_min_max(pos2(0.25, 0.0), pos2(0.75, 1.0)),
        );
        assert_eq!(
            cover_uv(bounds, vec2(200.0, 400.0)),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 0.5)),
        );
    }

    fn backdrop_and_button(output: &egui::FullOutput) -> Option<(Rect, Color32, egui::Pos2)> {
        let (index, group) = output
            .shapes
            .iter()
            .enumerate()
            .find_map(|(index, shape)| match &shape.shape {
                Shape::Vec(group) if matches!(group.first(), Some(Shape::Mesh(_))) => {
                    Some((index, group))
                }
                _ => None,
            })?;
        let [Shape::Mesh(mesh), Shape::Rect(overlay)] = group.as_slice() else {
            panic!("expected an image and a wash");
        };
        let button = output.shapes[index + 1..]
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text.contains("Choose VST3 bundle") => {
                    Some(text.pos)
                }
                _ => None,
            })
            .expect("the plug-in button should paint above the backdrop layer");
        assert_eq!(mesh.calc_bounds(), overlay.rect);
        Some((overlay.rect, overlay.fill, button))
    }

    #[test]
    fn legacy_picture_covers_compact_card_and_only_the_full_card_info() {
        let (_dir, document) = sidecar_colors([200, 36, 0]);
        let session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let card = Card {
            id: device(&session),
            stage: DeviceKind::Audio,
            slot: 0,
            value: &session.document().manifest()["tracks"][0]["devices"][0],
        };
        let ctx = egui::Context::default();
        let mut inspector = PluginInspector::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(210.0, 165.0))),
            ..Default::default()
        };
        let render = |inspector: &mut PluginInspector, clip, small| {
            ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if clip {
                        ui.set_clip_rect(Rect::from_min_size(pos2(0.0, 130.0), vec2(210.0, 20.0)));
                    }
                    inspector.show(ui, &session, track, card, Some(small), &mut vec![]);
                });
            })
        };
        render(&mut inspector, true, true);
        assert!(inspector.pictures.worker.is_none());
        let deadline = Instant::now() + Duration::from_secs(3);
        let (compact, fill, compact_button) = loop {
            let output = render(&mut inspector, false, true);
            if let Some(backdrop) = backdrop_and_button(&output) {
                break backdrop;
            }
            assert!(Instant::now() < deadline, "legacy backdrop did not load");
            thread::sleep(Duration::from_millis(2));
        };
        let (full, _, full_button) =
            backdrop_and_button(&render(&mut inspector, false, false)).unwrap();
        assert!(compact.contains(compact_button));
        assert!(full.bottom() < full_button.y);
        assert_eq!(compact_button, full_button);
        assert_eq!(fill, wash(theme::role("DeviceSection"))); // NotaPalette.cs:468
        let brightest = Color32::WHITE.blend(fill);
        let luminance = |color: Color32| {
            let rgba = egui::Rgba::from(color);
            0.2126 * rgba.r() + 0.7152 * rgba.g() + 0.0722 * rgba.b()
        };
        let contrast = (luminance(theme::MUTED) + 0.05) / (luminance(brightest) + 0.05);
        assert!(contrast >= 4.5, "muted text contrast: {contrast}");
        assert_ne!(brightest, theme::PANEL, "the image should still contribute");
    }
}
