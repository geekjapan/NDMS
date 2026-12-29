// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use eframe::egui::{
    Color32, ColorImage, ImageData, Pos2, Rect, TextureId,
    epaint::{ClippedPrimitive, Primitive, Vertex, textures::TexturesDelta},
};
use ndms_mcp::HostRequestError;

type RasterResult<T> = Result<T, HostRequestError>;

pub(crate) struct Canvas {
    size: [usize; 2],
    pixels: Vec<u8>,
    textures: BTreeMap<TextureId, ColorImage>,
    budget: usize,
}

impl Canvas {
    pub(crate) fn new(size: [usize; 2], fill: Color32) -> Self {
        let [r, g, b, _] = fill.to_array();
        Self {
            size,
            pixels: [r, g, b].repeat(size[0] * size[1]),
            textures: BTreeMap::new(),
            budget: 12_000_000,
        }
    }

    pub(super) fn update_textures(&mut self, delta: TexturesDelta) -> RasterResult<()> {
        self.upload(delta, 1024)
    }

    fn upload(&mut self, delta: TexturesDelta, max_side: usize) -> RasterResult<()> {
        for (id, change) in delta.set {
            let ImageData::Color(image) = change.image;
            let [width, height] = image.size;
            if width * height > max_side * max_side || width == 0 || height == 0 {
                return Err(HostRequestError::Failed);
            }
            if let Some([x, y]) = change.pos {
                let texture = self.textures.get_mut(&id).ok_or(HostRequestError::Failed)?;
                let stride = texture.size[0];
                if x + width > stride || y + height > texture.size[1] {
                    return Err(HostRequestError::Failed);
                }
                for row in 0..height {
                    let start = (y + row) * stride + x;
                    texture.pixels[start..start + width]
                        .copy_from_slice(&image.pixels[row * width..(row + 1) * width]);
                }
            } else {
                self.textures.insert(id, (*image).clone());
            }
        }
        Ok(())
    }

    // Native viewports use one texture atlas. The preview's fixed work and image
    // limits apply only to offscreen requests, not to the user's monitor.
    pub(crate) fn desktop_frame(
        &mut self,
        size: [usize; 2],
        scale: f32,
        mut primitives: Vec<ClippedPrimitive>,
        mut delta: TexturesDelta,
    ) -> RasterResult<&[u8]> {
        let free = std::mem::take(&mut delta.free);
        self.upload(delta, 8192)?;
        self.size = size;
        self.budget = usize::MAX;
        self.pixels.resize(size[0] * size[1] * 3, 0);
        self.pixels.fill(0);
        if scale != 1.0 {
            for clipped in &mut primitives {
                clipped.clip_rect = clipped.clip_rect * scale;
                if let Primitive::Mesh(mesh) = &mut clipped.primitive {
                    for vertex in &mut mesh.vertices {
                        vertex.pos *= scale;
                    }
                }
            }
        }
        self.paint(primitives, &|| false)?;
        for id in free {
            self.textures.remove(&id);
        }
        Ok(&self.pixels)
    }

    pub(super) fn paint(
        &mut self,
        primitives: Vec<ClippedPrimitive>,
        cancelled: &impl Fn() -> bool,
    ) -> RasterResult<()> {
        for ClippedPrimitive {
            clip_rect,
            primitive,
        } in primitives
        {
            if cancelled() {
                return Err(HostRequestError::Disconnected);
            }
            let Primitive::Mesh(mesh) = primitive else {
                return Err(HostRequestError::Unavailable);
            };
            let texture = self
                .textures
                .get(&mesh.texture_id)
                .ok_or(HostRequestError::Failed)?;
            let clip = clip_rect.intersect(Rect::from_min_max(
                Pos2::ZERO,
                Pos2::new(self.size[0] as f32, self.size[1] as f32),
            ));
            for indices in mesh.indices.chunks_exact(3) {
                let vertices =
                    [indices[0], indices[1], indices[2]].map(|index| mesh.vertices[index as usize]);
                triangle(
                    &mut self.pixels,
                    self.size[0],
                    clip,
                    texture,
                    vertices,
                    &mut self.budget,
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn color_image(self) -> ColorImage {
        ColorImage::from_rgb(self.size, &self.pixels)
    }

    pub(super) fn png(self) -> RasterResult<Vec<u8>> {
        let mut output = Vec::new();
        let mut encoder = png::Encoder::new(&mut output, self.size[0] as u32, self.size[1] as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fastest);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&self.pixels))
            .map_err(|_| HostRequestError::Failed)?;
        Ok(output)
    }
}

fn edge(a: Pos2, b: Pos2, point: Pos2) -> f32 {
    let ab = b - a;
    let ap = point - a;
    ab.x * ap.y - ab.y * ap.x
}

fn triangle(
    pixels: &mut [u8],
    width: usize,
    clip: Rect,
    texture: &ColorImage,
    [a, mut b, mut c]: [Vertex; 3],
    budget: &mut usize,
) -> RasterResult<()> {
    let mut area = edge(a.pos, b.pos, c.pos);
    if area < 0.0 {
        std::mem::swap(&mut b, &mut c);
        area = -area;
    }
    if !area.is_finite() || area <= f32::EPSILON {
        return Ok(());
    }
    let bounds = Rect::from_points(&[a.pos, b.pos, c.pos]).intersect(clip);
    let x0 = bounds.min.x.floor() as usize;
    let x1 = bounds.max.x.ceil() as usize;
    let y0 = bounds.min.y.floor() as usize;
    let y1 = bounds.max.y.ceil() as usize;
    if x1 <= x0 || y1 <= y0 {
        return Ok(());
    }
    *budget = budget
        .checked_sub((x1 - x0) * (y1 - y0))
        .ok_or(HostRequestError::Failed)?;

    let edges = [(b.pos, c.pos), (c.pos, a.pos), (a.pos, b.pos)];
    if a.uv == b.uv && a.uv == c.uv && a.color == b.color && a.color == c.color {
        let rgba = shade(a.color.to_array().map(f32::from), texel(texture, a.uv));
        fill_solid(pixels, width, bounds, edges, rgba);
        return Ok(());
    }
    let colors = [a.color, b.color, c.color].map(|color| color.to_array().map(f32::from));
    let inclusive = edges.map(|(from, to)| to.y > from.y || (to.y == from.y && to.x < from.x));
    let inverse_area = area.recip();
    for y in y0..y1 {
        for x in x0..x1 {
            let point = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
            if !clip.contains(point) {
                continue;
            }
            let weights = edges.map(|(from, to)| edge(from, to, point));
            if weights
                .iter()
                .zip(inclusive)
                .any(|(weight, include)| *weight < 0.0 || (*weight == 0.0 && !include))
            {
                continue;
            }
            let rgba = {
                let [wa, wb, wc] = weights.map(|weight| weight * inverse_area);
                let uv = Pos2::new(
                    wa * a.uv.x + wb * b.uv.x + wc * c.uv.x,
                    wa * a.uv.y + wb * b.uv.y + wc * c.uv.y,
                );
                let color = std::array::from_fn(|channel| {
                    wa * colors[0][channel] + wb * colors[1][channel] + wc * colors[2][channel]
                });
                shade(color, texel(texture, uv))
            };
            let index = (y * width + x) * 3;
            let dest = &mut pixels[index..index + 3];
            for channel in 0..3 {
                dest[channel] = (rgba[channel] + f32::from(dest[channel]) * (1.0 - rgba[3] / 255.0))
                    .round() as u8;
            }
        }
    }
    Ok(())
}

// Most of a desktop frame is solid panels. Intersect each row with the
// triangle's edges once, using the same half-open rule as textured meshes.
fn fill_solid(
    pixels: &mut [u8],
    width: usize,
    bounds: Rect,
    edges: [(Pos2, Pos2); 3],
    rgba: [f32; 4],
) {
    let rgb = rgba.map(|v| v.round() as u8);
    let inverse_alpha = 1.0 - rgba[3] / 255.0;
    'row: for y in (bounds.top() - 0.5).ceil() as usize..(bounds.bottom() + 0.5) as usize {
        let cy = y as f32 + 0.5;
        let mut start = (bounds.left() - 0.5).ceil() as usize;
        let mut end = (bounds.right() + 0.5) as usize;
        for (from, to) in edges {
            if from.y == to.y {
                if (cy <= from.y) == (to.x > from.x) {
                    continue 'row;
                }
            } else {
                let x = from.x + (cy - from.y) * (to.x - from.x) / (to.y - from.y);
                if to.y > from.y {
                    end = end.min((x + 0.5) as usize);
                } else {
                    start = start.max((x + 0.5) as usize);
                }
            }
        }
        if start >= end {
            continue;
        }
        let row = &mut pixels[(y * width + start) * 3..(y * width + end) * 3];
        if inverse_alpha == 0.0 {
            row[..3].copy_from_slice(&rgb[..3]);
            let mut copied = 3;
            while copied < row.len() {
                let len = copied.min(row.len() - copied);
                row.copy_within(..len, copied);
                copied += len;
            }
        } else {
            for pixel in row.chunks_exact_mut(3) {
                for ch in 0..3 {
                    pixel[ch] = (rgba[ch] + f32::from(pixel[ch]) * inverse_alpha).round() as u8;
                }
            }
        }
    }
}

fn shade(color: [f32; 4], texture: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|channel| color[channel] * texture[channel] / 255.0)
}

fn texel(texture: &ColorImage, uv: Pos2) -> [f32; 4] {
    let [width, height] = texture.size;
    let x = (uv.x * width as f32 - 0.5).clamp(0.0, (width - 1) as f32);
    let y = (uv.y * height as f32 - 0.5).clamp(0.0, (height - 1) as f32);
    let (left, top) = (x as usize, y as usize);
    let right = (left + 1).min(width - 1);
    let bottom = (top + 1).min(height - 1);
    let [tl, tr, bl, br] = [
        top * width + left,
        top * width + right,
        bottom * width + left,
        bottom * width + right,
    ]
    .map(|index| texture.pixels[index].to_array().map(f32::from));
    std::array::from_fn(|channel| {
        let a = tl[channel] + x.fract() * (tr[channel] - tl[channel]);
        let b = bl[channel] + x.fract() * (br[channel] - bl[channel]);
        a + y.fract() * (b - a)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{epaint::WHITE_UV, pos2};

    #[test]
    fn offscreen_triangle_rejects_excess_pixel_work_before_painting() {
        let texture = ColorImage::filled([1, 1], Color32::WHITE);
        let rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(4.0, 4.0));
        let vertices = [rect.min, rect.right_top(), rect.left_bottom()].map(|pos| Vertex {
            pos,
            uv: WHITE_UV,
            color: Color32::WHITE,
        });
        let mut pixels = [0; 4 * 4 * 3];
        assert_eq!(
            triangle(&mut pixels, 4, rect, &texture, vertices, &mut 15),
            Err(HostRequestError::Failed)
        );
        assert_eq!(pixels, [0; 4 * 4 * 3]);
        triangle(&mut pixels, 4, rect, &texture, vertices, &mut 16).unwrap();
        assert_eq!(&pixels[..3], &[255; 3]);
        assert_eq!(&pixels[pixels.len() - 3..], &[0; 3]);
    }

    #[test]
    fn f2119_solid_scanlines_match_textured_meshes_at_fractional_clip_edges() {
        let texture = ColorImage::filled([1, 1], Color32::WHITE);
        let clip = Rect::from_min_max(pos2(0.5, 1.5), pos2(8.5, 8.5));
        for points in [
            [pos2(-2., 1.5), pos2(11., 1.5), pos2(2., 9.)],
            [pos2(2.5, 9.), pos2(7., 9.), pos2(4., -1.)],
            [pos2(9., 0.), pos2(0., 9.), pos2(9., 9.)],
            [pos2(0., 9.), pos2(9., 0.), pos2(0., 0.)],
        ] {
            let mut vertices = points.map(|pos| Vertex {
                pos,
                uv: WHITE_UV,
                color: Color32::from_rgba_premultiplied(100, 30, 63, 128),
            });
            let mut solid = [21; 9 * 9 * 3];
            let mut textured = solid;
            triangle(&mut solid, 9, clip, &texture, vertices, &mut 81).unwrap();
            vertices[1].uv.x = 1.;
            triangle(&mut textured, 9, clip, &texture, vertices, &mut 81).unwrap();
            assert_eq!(solid, textured);
        }
    }

    #[test]
    fn f2119_scaled_cpu_windows_share_font_textures_and_obey_clip_edges() {
        use eframe::egui::{Mesh, TextureOptions, epaint::ImageDelta};
        let mut canvas = Canvas::new([0, 0], Color32::BLACK);
        let id = TextureId::Managed(1);
        let mut mesh = Mesh::with_texture(id);
        mesh.add_rect_with_uv(
            Rect::from_min_max(pos2(-1., -1.), pos2(6., 6.)),
            Rect::ZERO,
            Color32::WHITE,
        );
        let clipped = ClippedPrimitive {
            clip_rect: Rect::from_min_max(pos2(1., 1.), pos2(3., 3.)),
            primitive: Primitive::Mesh(mesh),
        };
        let red = ColorImage::filled([1, 1], Color32::RED);
        let green = ColorImage::filled([1, 1], Color32::GREEN);
        for (scale, update, expected) in [
            (
                1.,
                Some(ImageDelta::full(red, TextureOptions::LINEAR)),
                [255, 0, 0],
            ),
            (2., None, [255, 0, 0]),
            (
                2.,
                Some(ImageDelta::partial([0, 0], green, TextureOptions::LINEAR)),
                [0, 255, 0],
            ),
        ] {
            let delta = TexturesDelta {
                set: update.into_iter().map(|image| (id, image)).collect(),
                ..Default::default()
            };
            let pixels = canvas
                .desktop_frame([9, 9], scale, vec![clipped.clone()], delta)
                .unwrap();
            let range = scale as usize..3 * scale as usize;
            for (i, rgb) in pixels.chunks_exact(3).enumerate() {
                assert_eq!(
                    rgb,
                    if range.contains(&(i % 9)) && range.contains(&(i / 9)) {
                        expected
                    } else {
                        [0; 3]
                    }
                );
            }
        }
    }
}
