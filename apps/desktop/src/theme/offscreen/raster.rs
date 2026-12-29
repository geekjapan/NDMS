// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use eframe::egui::{
    Color32, ColorImage, ImageData, Pos2, Rect, TextureId,
    epaint::{ClippedPrimitive, Primitive, Vertex, textures::TexturesDelta},
};
use ndms_mcp::HostRequestError;

type RasterResult<T> = Result<T, HostRequestError>;

pub(super) struct Canvas {
    size: [usize; 2],
    pixels: Vec<u8>,
    textures: BTreeMap<TextureId, ColorImage>,
    budget: usize,
}

impl Canvas {
    pub(super) fn new(size: [usize; 2], fill: Color32) -> Self {
        let [r, g, b, _] = fill.to_array();
        Self {
            size,
            pixels: [r, g, b].repeat(size[0] * size[1]),
            textures: BTreeMap::new(),
            budget: 12_000_000,
        }
    }

    pub(super) fn update_textures(&mut self, delta: TexturesDelta) -> RasterResult<()> {
        for (id, change) in delta.set {
            let ImageData::Color(image) = change.image;
            let [width, height] = image.size;
            if width * height > 1024 * 1024 || width == 0 || height == 0 {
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

    let solid = (a.uv == b.uv && a.uv == c.uv && a.color == b.color && a.color == c.color)
        .then(|| shade(a.color.to_array().map(f32::from), texel(texture, a.uv)));
    let colors = [a.color, b.color, c.color].map(|color| color.to_array().map(f32::from));
    let edges = [(b.pos, c.pos), (c.pos, a.pos), (a.pos, b.pos)];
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
            let rgba = solid.unwrap_or_else(|| {
                let [wa, wb, wc] = weights.map(|weight| weight * inverse_area);
                let uv = Pos2::new(
                    wa * a.uv.x + wb * b.uv.x + wc * c.uv.x,
                    wa * a.uv.y + wb * b.uv.y + wc * c.uv.y,
                );
                let color = std::array::from_fn(|channel| {
                    wa * colors[0][channel] + wb * colors[1][channel] + wc * colors[2][channel]
                });
                shade(color, texel(texture, uv))
            });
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
}
