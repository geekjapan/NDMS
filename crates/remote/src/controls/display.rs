// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Generic knob bars, glyphs and RLE4 follow Nota ea4778c2.

use base64::{Engine, engine::general_purpose::STANDARD};
use ndms_session::TrackId;
use serde_json::{Value, json};

use super::{ControlPage, Cursor, DisplayReadback};

mod picture;
pub(super) use picture::Picture;

const WIDTH: usize = 128;
const HEIGHT: usize = 48;
const BAR_TOP: usize = 10;
const BAR_BOTTOM: usize = 40;
const BAR_HEIGHT: usize = BAR_BOTTOM - BAR_TOP + 1;
const SLOTS: usize = 8;
const SLOT_WIDTH: usize = WIDTH / SLOTS;

#[derive(Clone, PartialEq)]
pub(crate) struct MacroFrame {
    track: Option<TrackId>,
    generation: u64,
    cursor: Cursor,
    page: Option<Page>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Page {
    title: String,
    heights: [Option<usize>; SLOTS],
    picture: Option<Picture>,
    overlay: Option<String>,
    readback: Option<DisplayReadback>,
}

impl Page {
    pub(super) fn new(
        device: &str,
        page: &ControlPage,
        picture: Option<Picture>,
        overlay: Option<String>,
        readback: Option<&DisplayReadback>,
    ) -> Self {
        Self {
            readback: readback
                .filter(|reading| {
                    picture
                        .as_ref()
                        .is_some_and(|picture| picture.accepts(reading))
                })
                .cloned(),
            picture,
            overlay: overlay.map(|value| {
                value
                    .chars()
                    .take(31)
                    .map(|ch| ch.to_ascii_uppercase())
                    .collect()
            }),
            title: device
                .chars()
                .chain(std::iter::once(' '))
                .chain(page.name.chars())
                .take(WIDTH / 4)
                .map(|ch| ch.to_ascii_uppercase())
                .collect(),
            heights: std::array::from_fn(|slot| {
                let knob = page.knobs.get(slot)?;
                if knob.name.is_empty() || !knob.normalized.is_finite() {
                    return None;
                }
                let height = knob.normalized.clamp(0.0, 1.0) * BAR_HEIGHT as f64;
                Some(height.round_ties_even() as usize)
            }),
        }
    }
}

impl MacroFrame {
    pub(super) fn new(
        track: Option<TrackId>,
        generation: u64,
        cursor: Cursor,
        page: Option<Page>,
    ) -> Self {
        Self {
            track,
            generation,
            cursor,
            page,
        }
    }

    pub(crate) fn packet(&self, seq: u64) -> Value {
        let mut dots = [0_u8; WIDTH * HEIGHT];
        if let Some(page) = &self.page {
            if let Some(overlay) = &page.overlay {
                dots[..7 * WIDTH].fill(13);
                text(&mut dots, overlay, 2, 1, 0);
            } else {
                text(&mut dots, &page.title, 0, 0, 15);
                for x in (0..WIDTH).step_by(2) {
                    dots[6 * WIDTH + x] = 2;
                }
            }
            if let Some(picture) = &page.picture {
                picture.draw(&mut dots);
                if let Some(readback) = &page.readback {
                    picture::draw_readback(&mut dots, readback);
                }
            } else {
                for (slot, height) in page.heights.iter().enumerate() {
                    let x = slot * SLOT_WIDTH;
                    let top = if height.is_some() {
                        BAR_TOP
                    } else {
                        BAR_BOTTOM
                    };
                    for y in top..=BAR_BOTTOM {
                        let level = if BAR_BOTTOM - y < height.unwrap_or(0) {
                            10
                        } else {
                            1
                        };
                        dots[y * WIDTH + x + 2..y * WIDTH + x + SLOT_WIDTH - 2].fill(level);
                    }
                    let label = char::from(b'1' + slot as u8).to_string();
                    text(&mut dots, &label, x + (SLOT_WIDTH - 3) / 2, HEIGHT - 5, 5);
                }
            }
        } else {
            let message = "NO DEVICES";
            text(
                &mut dots,
                message,
                (WIDTH - (4 * message.len() - 1)) / 2,
                26,
                10,
            );
        }
        let rle: Vec<_> = dots
            .chunk_by(|a, b| a == b)
            .flat_map(|run| {
                run.chunks(16)
                    .map(|chunk| ((chunk.len() as u8 - 1) << 4) | chunk[0])
            })
            .collect();
        json!({
            "t":"led","id":self.track.map_or(json!(0), |id| json!(id)),
            "di":self.cursor.device,"pg":self.cursor.page,
            "w":WIDTH,"h":HEIGHT,"bpp":4,"enc":"rle4","seq":seq,
            "g":self.generation,"f":STANDARD.encode(rle)
        })
    }
}

fn text(dots: &mut [u8; WIDTH * HEIGHT], value: &str, x: usize, y: usize, level: u8) {
    for (column, ch) in value.chars().take((WIDTH - x) / 4).enumerate() {
        let bits = glyph(ch);
        for row in 0..5 {
            for col in 0..3 {
                if bits & (1 << (14 - (row * 3 + col))) != 0 {
                    dots[(y + row) * WIDTH + x + column * 4 + col] = level;
                }
            }
        }
    }
}

fn glyph(ch: char) -> u16 {
    match ch {
        'A' => 0b010_101_111_101_101,
        'B' => 0b110_101_110_101_110,
        'C' => 0b011_100_100_100_011,
        'D' => 0b110_101_101_101_110,
        'E' => 0b111_100_110_100_111,
        'F' => 0b111_100_110_100_100,
        'G' => 0b011_100_101_101_011,
        'H' => 0b101_101_111_101_101,
        'I' => 0b111_010_010_010_111,
        'J' => 0b001_001_001_101_010,
        'K' => 0b101_101_110_101_101,
        'L' => 0b100_100_100_100_111,
        'M' => 0b101_111_111_101_101,
        'N' => 0b110_101_101_101_101,
        'O' => 0b010_101_101_101_010,
        'P' => 0b110_101_110_100_100,
        'Q' => 0b010_101_101_110_011,
        'R' => 0b110_101_110_101_101,
        'S' => 0b011_100_010_001_110,
        'T' => 0b111_010_010_010_010,
        'U' => 0b101_101_101_101_111,
        'V' => 0b101_101_101_101_010,
        'W' => 0b101_101_111_111_101,
        'X' => 0b101_101_010_101_101,
        'Y' => 0b101_101_010_010_010,
        'Z' => 0b111_001_010_100_111,
        '0' => 0b111_101_101_101_111,
        '1' => 0b010_110_010_010_111,
        '2' => 0b110_001_010_100_111,
        '3' => 0b110_001_010_001_110,
        '4' => 0b101_101_111_001_001,
        '5' => 0b111_100_110_001_110,
        '6' => 0b011_100_111_101_111,
        '7' => 0b111_001_010_010_010,
        '8' => 0b111_101_111_101_111,
        '9' => 0b111_101_111_001_110,
        '.' => 0b000_000_000_000_010,
        ',' => 0b000_000_000_010_100,
        '-' => 0b000_000_111_000_000,
        '+' => 0b000_010_111_010_000,
        '%' => 0b101_001_010_100_101,
        '/' => 0b001_001_010_100_100,
        ':' => 0b000_010_000_010_000,
        '>' => 0b100_010_001_010_100,
        '<' => 0b001_010_100_010_001,
        '&' => 0b010_101_010_101_011,
        '#' => 0b101_111_101_111_101,
        '(' => 0b010_100_100_100_010,
        ')' => 0b010_001_001_001_010,
        '=' => 0b000_111_000_111_000,
        '\'' => 0b010_010_000_000_000,
        '_' => 0b000_000_000_000_111,
        '!' => 0b010_010_010_000_010,
        '*' => 0b000_101_010_101_000,
        '^' => 0b010_101_000_000_000,
        '~' => 0b000_011_110_000_000,
        ' ' => 0,
        _ => 0b110_001_010_000_010,
    }
}
