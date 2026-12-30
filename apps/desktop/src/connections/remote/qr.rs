// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::net::SocketAddr;

use eframe::egui::{self, Color32, Mesh, Rect, Ui, Vec2};
use qrcode::{Color, QrCode};

const QUIET: usize = 4;

pub(super) fn encode(address: SocketAddr, code: &str) -> Option<QrCode> {
    // A phone cannot reach the desktop's loopback address.
    if !matches!(address, SocketAddr::V4(v4) if v4.ip().is_private()) {
        return None;
    }
    QrCode::new(format!("http://{address}/#p={code}")).ok()
}

pub(super) fn show(ui: &mut Ui, qr: &QrCode) {
    let scale = ui.pixels_per_point();
    let width = (qr.width() + 2 * QUIET) as f32;
    let pixels = (ui.available_width().min(150.0) * scale / width).floor();
    if pixels < 2.0 {
        return;
    }
    let unit = pixels / scale;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(width * unit), egui::Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Image, true, loc("Scan to pair a phone"))
    });
    let origin = (rect.min * scale).round() / scale;
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(Rect::from_min_size(origin, rect.size()), Color32::WHITE);
    for y in 0..qr.width() {
        for x in 0..qr.width() {
            if qr[(x, y)] == Color::Dark {
                let offset = egui::vec2((x + QUIET) as f32, (y + QUIET) as f32);
                mesh.add_colored_rect(
                    Rect::from_min_size(origin + offset * unit, Vec2::splat(unit)),
                    Color32::BLACK,
                );
            }
        }
    }
    ui.painter().add(mesh);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_pairing_renders_only_the_fragment_code_with_a_pixel_aligned_quiet_zone() {
        assert!(encode("127.0.0.1:7700".parse().unwrap(), "0042").is_none());
        let qr = encode("192.168.7.12:7700".parse().unwrap(), "0042").unwrap();
        let expected = QrCode::new("http://192.168.7.12:7700/#p=0042").unwrap();
        assert_eq!(qr.to_colors(), expected.to_colors());
        let ctx = egui::Context::default();
        for scale in [1.0, 1.25, 2.0] {
            ctx.set_pixels_per_point(scale);
            let frame = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| show(ui, &qr));
            });
            let mesh = frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Mesh(mesh) => Some(mesh),
                    _ => None,
                })
                .unwrap();
            let mut cells = mesh.vertices.chunks_exact(4);
            let border = cells.next().unwrap();
            assert!(border.iter().all(|v| v.color == Color32::WHITE));
            let origin = border[0].pos;
            let unit = (border[3].pos.x - origin.x) / (qr.width() + 8) as f32;
            let mut actual = vec![Color::Light; qr.width() * qr.width()];
            for cell in cells {
                assert!(cell.iter().all(|v| v.color == Color32::BLACK));
                for v in cell {
                    let px = v.pos * frame.pixels_per_point;
                    assert!(px.distance(px.round()) < 0.001);
                }
                let offset = ((cell[0].pos - origin) / unit).round();
                let x = offset.x as usize - 4;
                let y = offset.y as usize - 4;
                assert!(x < qr.width() && y < qr.width());
                actual[y * qr.width() + x] = Color::Dark;
            }
            assert_eq!(actual, expected.to_colors());
        }
    }
}
