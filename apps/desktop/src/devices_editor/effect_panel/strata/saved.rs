// SPDX-License-Identifier: AGPL-3.0-only
// Strata's saved layer format follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    fs::File,
    io::{BufReader, Cursor, Read, Seek, SeekFrom},
    sync::{Arc, OnceLock},
};

use eframe::egui::{self, Ui};
use ndms_media::Audio;

use super::{BINS, Layer, Panel, Saved, Source, wave};

#[derive(Clone)]
enum Key {
    Bundle(String),
    Rack(Arc<[u8]>),
}

impl Key {
    fn new(saved: Saved<'_>) -> Self {
        match saved {
            Saved::Bundle(reference) => Self::Bundle(reference.to_owned()),
            Saved::Rack(bytes) => Self::Rack(Arc::clone(bytes)),
        }
    }

    fn names(&self, saved: Saved<'_>) -> bool {
        match (self, saved) {
            (Self::Bundle(known), Saved::Bundle(reference)) => known == reference,
            (Self::Rack(known), Saved::Rack(bytes)) => Arc::ptr_eq(known, bytes),
            _ => false,
        }
    }
}

#[derive(Clone)]
struct Cache {
    key: Key,
    generation: u64,
    read: Arc<OnceLock<Option<Arc<SavedLoop>>>>,
}

pub(super) enum Preview {
    Loading,
    Unavailable,
    Ready(Arc<SavedLoop>),
}

pub(super) struct SavedLoop {
    pub(super) layers: Vec<Layer>,
}

pub(super) fn bars(ui: &Ui, panel: &Panel<'_>, saved: Saved<'_>) -> Option<u32> {
    let read = || {
        open(panel, saved)
            .filter(|file| file.length > 0 && !file.layers.is_empty())
            .map(|file| file.bars)
    };
    let Saved::Bundle(reference) = saved else {
        return read();
    };
    let key = ui
        .id()
        .with(("strata-bars", panel.stamp.generation, reference));
    if let Some(bars) = ui.data(|d| d.get_temp::<Option<u32>>(key)) {
        return bars;
    }
    let bars = read();
    ui.data_mut(|d| d.insert_temp(key, bars));
    bars
}

impl Cache {
    fn start(ui: &Ui, panel: &Panel<'_>, saved: Saved<'_>) -> Self {
        let read = Arc::new(OnceLock::new());
        if let Some(file) = open(panel, saved) {
            let read = Arc::clone(&read);
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let preview = file.preview().map(Arc::new);
                let _ = read.set(preview);
                ctx.request_repaint();
            });
        } else {
            let _ = read.set(None);
        }
        Self {
            key: Key::new(saved),
            generation: panel.stamp.generation,
            read,
        }
    }
}

pub(super) fn preview(ui: &Ui, panel: &Panel<'_>, saved: Saved<'_>) -> Preview {
    let id = ui.id().with("saved-strata");
    let cached = ui.data(|data| data.get_temp::<Cache>(id));
    let cache = if let Some(cache) =
        cached.filter(|cache| cache.generation == panel.stamp.generation && cache.key.names(saved))
    {
        cache
    } else {
        if !ui.is_rect_visible(egui::Rect::from_min_size(
            ui.next_widget_position(),
            egui::vec2(ui.available_width(), 24.0),
        )) {
            return Preview::Loading;
        }
        let cache = Cache::start(ui, panel, saved);
        ui.data_mut(|data| data.insert_temp(id, cache.clone()));
        cache
    };
    match cache.read.get() {
        Some(Some(loop_)) => Preview::Ready(Arc::clone(loop_)),
        Some(None) => Preview::Unavailable,
        None => Preview::Loading,
    }
}

pub(super) fn export(
    panel: &Panel<'_>,
    saved: Saved<'_>,
    layer: usize,
    chosen: &Layer,
) -> Option<Audio> {
    open(panel, saved)?.export(layer, chosen)
}

#[derive(Clone, Copy)]
struct Mix {
    feedback: f32,
    speed: f64,
    reverse: bool,
}

type PrepareMix = Box<dyn FnOnce() -> Option<Audio> + Send>;

pub(super) fn prepare_mix(panel: &Panel<'_>, source: Source<'_>) -> Option<PrepareMix> {
    let mix = Mix {
        feedback: (panel.value(0) as f32 * 0.01).clamp(0.0, 1.0),
        speed: f64::from((panel.value(2) as f32).clamp(0.25, 4.0)),
        reverse: panel.value(6) as f32 > 0.5,
    };
    match source {
        Source::Saved(saved) => open(panel, saved)?.prepare_mix(mix),
        Source::Live(_) => {
            let bytes = panel
                .observer?
                .read_strata_loop(ndms_project::MAX_STRATA_STATE_BYTES)?;
            let size = bytes.len() as u64;
            LoopFile::new(Cursor::new(bytes), size)?.prepare_mix(mix)
        }
    }
}

trait Input: Read + Seek + Send {}

impl<R: Read + Seek + Send> Input for R {}

fn open(panel: &Panel<'_>, saved: Saved<'_>) -> Option<LoopFile<Box<dyn Input>>> {
    let reference = match saved {
        Saved::Bundle(reference) => reference,
        Saved::Rack(bytes) => {
            let size = bytes.len() as u64;
            return LoopFile::new(
                Box::new(Cursor::new(Arc::clone(bytes))) as Box<dyn Input>,
                size,
            )
            .or_else(|| readable(bytes));
        }
    };
    if !reference.replace('\\', "/").starts_with("plugin-states/") {
        return None;
    }
    let path = panel
        .session
        .document()
        .resolve_bundle_file(reference)
        .ok()?;
    let file = File::open(&path).ok()?;
    let size = file.metadata().ok()?.len();
    LoopFile::new(Box::new(BufReader::new(file)) as Box<dyn Input>, size).or_else(|| {
        let limit = ndms_project::MAX_STATE_BYTES as u64;
        let bytes = (size <= limit).then(|| std::fs::read(path).ok())??;
        readable(&bytes)
    })
}

/// A damaged loop shows the part that plays.
fn readable(bytes: &[u8]) -> Option<LoopFile<Box<dyn Input>>> {
    let readable = ndms_effects::recover_state(15, bytes)?;
    let size = readable.len() as u64;
    LoopFile::new(Box::new(Cursor::new(readable)), size)
}

struct LoopFile<R> {
    reader: R,
    bars: u32,
    rate: u32,
    length: usize,
    layers: Vec<Layer>,
}

impl<R: Read + Seek> LoopFile<R> {
    fn new(mut reader: R, size: u64) -> Option<Self> {
        let info = ndms_session::StrataStateInfo::read(&mut reader, size).ok()?;
        let layers = info
            .layers
            .into_iter()
            .map(|layer| Layer {
                gain: layer.gain_db,
                muted: layer.muted,
                recording: layer.recording,
                wave: [0.0; BINS],
            })
            .collect();
        Some(Self {
            reader,
            bars: info.bars,
            rate: info.sample_rate,
            length: info.frames,
            layers,
        })
    }

    fn prepare_mix(self, mix: Mix) -> Option<PrepareMix>
    where
        R: Send + 'static,
    {
        if self.length == 0
            || self.layers.is_empty()
            || (self.layers.len() == 1 && self.layers[0].recording)
            || !mix.feedback.is_finite()
            || !mix.speed.is_finite()
        {
            return None;
        }
        Some(Box::new(move || self.mix(mix)))
    }

    fn mix(self, mix: Mix) -> Option<Audio> {
        let Self {
            mut reader,
            rate,
            length,
            layers,
            ..
        } = self;
        let mut sum = Vec::new();
        sum.try_reserve_exact(length).ok()?;
        sum.resize(length, [0.0; 2]);
        for (index, layer) in layers.iter().enumerate() {
            if layer.muted || layer.recording {
                reader.seek(SeekFrom::Current(length as i64 * 8)).ok()?;
                continue;
            }
            let age = (layers.len() - 1 - index) as f32;
            let gain = 10.0_f32.powf(layer.gain / 20.0) * mix.feedback.powf(age);
            for out in &mut sum {
                let frame = read_frame(&mut reader)?;
                out[0] += frame[0] * gain;
                out[1] += frame[1] * gain;
            }
        }
        drop(reader);

        let count = ((length as f64 / mix.speed).round_ties_even() as usize).max(1);
        let mut frames = Vec::new();
        frames.try_reserve_exact(count).ok()?;
        let mut position = 0.0_f64;
        let step = if mix.reverse { -mix.speed } else { mix.speed };
        for _ in 0..count {
            let start = position as usize;
            let end = (start + 1) % length;
            let fraction = position.fract() as f32;
            let (a, b) = (sum[start], sum[end]);
            frames.push([
                a[0] + fraction * (b[0] - a[0]),
                a[1] + fraction * (b[1] - a[1]),
            ]);
            position = (position + step).rem_euclid(length as f64);
        }
        let audio = Audio {
            sample_rate: rate,
            frames,
        };
        audio.validate().ok()?;
        Some(audio)
    }

    fn preview(mut self) -> Option<SavedLoop> {
        if self.length == 0 {
            return Some(SavedLoop { layers: Vec::new() });
        }
        for layer in &mut self.layers {
            layer.wave = wave(self.length, || read_frame(&mut self.reader))?;
        }
        Some(SavedLoop {
            layers: self.layers,
        })
    }

    fn export(mut self, index: usize, chosen: &Layer) -> Option<Audio> {
        let layer = self.layers.get(index)?;
        if self.length == 0 || layer.recording {
            return None;
        }
        self.reader
            .seek(SeekFrom::Current(index as i64 * self.length as i64 * 8))
            .ok()?;
        let mut frames = Vec::new();
        frames.try_reserve_exact(self.length).ok()?;
        let peaks = wave(self.length, || {
            let frame = read_frame(&mut self.reader)?;
            frames.push(frame);
            Some(frame)
        })?;
        (peaks == chosen.wave).then_some(Audio {
            sample_rate: self.rate,
            frames,
        })
    }
}

fn read_words<const N: usize>(reader: &mut impl Read) -> Option<[[u8; 4]; N]> {
    let mut words = [[0; 4]; N];
    for word in &mut words {
        reader.read_exact(word).ok()?;
    }
    Some(words)
}

fn read_frame(reader: &mut impl Read) -> Option<[f32; 2]> {
    Some(read_words(reader)?.map(f32::from_le_bytes))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn loop_mix_matches_nota_layer_order_speed_reverse_and_rounding() {
        let loud = 20.0 * 2.0_f32.log10();
        let words = [
            1_i32,
            44_100,
            5,
            1,
            4,
            0,
            0,
            0,
            loud.to_bits() as i32,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            2,
        ];
        let mut bytes: Vec<_> = words.into_iter().flat_map(i32::to_le_bytes).collect();
        let pcm = [
            [[1.0, 0.0], [0.0, 1.0], [-1.0, 0.0], [0.0, -1.0], [1.0, 1.0]],
            [
                [1.0, 0.0],
                [1.0, 1.0],
                [-1.0, 0.0],
                [-1.0, -1.0],
                [0.0, 1.0],
            ],
            [[0.5, -0.5]; 5],
            [[0.25, -0.25]; 5],
        ];
        bytes.extend(
            pcm.into_iter()
                .flatten()
                .flatten()
                .flat_map(f32::to_le_bytes),
        );
        let render = |speed| {
            LoopFile::new(Cursor::new(bytes.clone()), bytes.len() as u64)
                .unwrap()
                .prepare_mix(Mix {
                    speed,
                    feedback: 0.5,
                    reverse: true,
                })
                .unwrap()()
            .unwrap()
        };
        let fast = render(2.0);
        assert_eq!(fast.sample_rate, 44_100);
        // At 2x, 2.5 frames rounds to 2 and reverse starts at frame 0.
        assert_eq!(fast.frames, [[0.625, 0.0], [-0.5, -0.625]]);
        let slow = render(0.5);
        assert_eq!(slow.frames.len(), 10);
        assert_eq!(slow.frames[1], [0.375, 0.3125]);
        assert_eq!(slow.frames[3], [-0.1875, 0.0]);
        assert_eq!(slow.frames[9], [0.5625, 0.3125]);
    }

    #[test]
    fn saved_preview_and_export_read_the_correct_layer_even_when_muted() {
        let bytes = super::super::tests::state_bytes();
        let open = |size| LoopFile::new(Cursor::new(&bytes), size);
        assert!(open(bytes.len() as u64 - 1).is_none());

        let size = bytes.len() as u64;
        let preview = open(size).unwrap().preview().unwrap();
        assert!(preview.layers[1].muted);
        assert_eq!(preview.layers[1].wave[..BINS / 2], [0.75; BINS / 2]);
        assert_eq!(preview.layers[1].wave[BINS / 2..], [0.3125; BINS / 2]);
        let audio = open(size).unwrap().export(1, &preview.layers[1]).unwrap();
        assert_eq!(audio.sample_rate, 32_000);
        assert_eq!(audio.frames, [[1.25, -0.25], [0.125, -0.5]]);
        assert!(open(size).unwrap().export(1, &preview.layers[0]).is_none());

        let mut bytes = bytes;
        bytes[40..44].copy_from_slice(&2_i32.to_le_bytes());
        assert!(
            LoopFile::new(Cursor::new(&bytes), size)
                .unwrap()
                .export(1, &preview.layers[1])
                .is_none()
        );
    }
}
