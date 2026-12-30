// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

use eframe::egui::Context;
use ndms_engine::{LiveSources, Renderer, StreamingPolicy, WarpStore};
use ndms_instruments::{MosaicAddress, MosaicLoader, MosaicProgress};
use ndms_media::{Audio, WavReader};
use ndms_plugins::PluginId;
use ndms_project::ProjectDocument;
use ndms_racks::{RackKind, RackState};
use ndms_session::{ProjectSession, RackHostedAddress, SessionMedia, TrackId};
use ndms_transport::{MeterMap, TempoMap};
use serde_json::Value;

use crate::theme::track_palette::{SHADES, SIZE};

pub const EXPORT_RATE: u32 = 48_000;

pub struct Song {
    pub tracks: Vec<Track>,
    pub tempo: TempoMap,
    /// The written signatures, which the click, tempo mapping and meter lane follow.
    pub meter: MeterMap,
    /// The bars every screen counts. See [`MeterMap::screen_bars`].
    pub bars: MeterMap,
    pub base_bpm: f64,
    pub automated_tempo: bool,
    pub end_beat: f64,
    pub warnings: Vec<String>,
}

pub struct Track {
    pub id: TrackId,
    pub number: usize,
    pub color: usize,
    pub kind: &'static str,
    pub title: String,
    pub volume: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
    pub clips: Vec<Clip>,
}

pub struct Clip {
    pub title: String,
    pub start: f64,
    pub end: f64,
    pub active: bool,
    pub content: ClipContent,
}

impl Clip {
    pub(crate) fn session_slot(slot: &Value) -> Self {
        let audio = &slot["audio"];
        let (title, content) = if audio.is_object() {
            (
                name(&audio["name"]).unwrap_or("Audio clip"),
                ClipContent::Audio {
                    reference: audio["sample"].as_str().unwrap_or_default().into(),
                    source_start: number(&audio["sourceOffsetFrames"], 0.0).max(0.0) as usize,
                    gain: number(&audio["gain"], 1.0),
                    reverse: audio["reversed"].as_bool().unwrap_or(false),
                },
            )
        } else {
            let notes = array(&slot["notes"])
                .iter()
                .map(|note| {
                    let start = number(&note["start"], 0.0);
                    Note {
                        start,
                        end: start + number(&note["length"], 0.0).max(0.0),
                        pitch: number(&note["pitch"], 60.0).clamp(0.0, 127.0) as f32,
                    }
                })
                .collect();
            ("MIDI clip", ClipContent::Midi(notes))
        };
        Self {
            title: name(&slot["name"]).unwrap_or(title).into(),
            start: 0.0,
            end: slot["lengthBeats"]
                .as_f64()
                .filter(|length| *length > 0.0)
                .unwrap_or(4.0),
            active: true,
            content,
        }
    }
}

pub enum ClipContent {
    Audio {
        reference: String,
        source_start: usize,
        gain: f64,
        reverse: bool,
    },
    Midi(Vec<Note>),
}

pub(crate) fn track_palette_index(tracks: &[Value], index: usize) -> usize {
    const AUTO_ORDER: [usize; 9] = [0, 3, 4, 5, 6, 1, 8, 7, 2];

    fn effective(tracks: &[Value], index: usize, depth: usize) -> usize {
        let track = &tracks[index];
        if let Some(saved) = track["colorIndex"].as_u64() {
            return saved as usize;
        }
        if track["type"] == 2 {
            let nth = tracks[..index]
                .iter()
                .filter(|row| row["type"] == 2)
                .count();
            return SIZE + nth % 2;
        }
        if depth < 8
            && let Some(group) = track["groupId"].as_u64().map(|id| id as usize)
            && group != index
            && tracks.get(group).is_some_and(|row| row["type"] == 3)
        {
            let parent = effective(tracks, group, depth + 1);
            if parent < SIZE {
                let nth = tracks[..index]
                    .iter()
                    .filter(|row| row["type"] != 2 && row["groupId"] == group)
                    .count();
                return (parent / SHADES) * SHADES + nth % SHADES;
            }
        }
        let nth = tracks[..index]
            .iter()
            .filter(|row| row["type"] != 2)
            .count();
        AUTO_ORDER[nth % AUTO_ORDER.len()] * SHADES
    }

    effective(tracks, index, 0)
}

pub struct Note {
    pub start: f64,
    pub end: f64,
    pub pitch: f32,
}

impl Song {
    pub fn read(session: &ProjectSession, assets: &Assets) -> Self {
        let document = session.document();
        let data = document.manifest();
        let mut warnings = document.warnings().to_vec();
        let tempo = session.playback_tempo().unwrap_or_else(|error| {
            warnings.push(format!("Tempo map: {error}"));
            TempoMap::constant(120.0).expect("120 BPM is valid")
        });
        warnings.extend(MeterMap::load_warning(data));
        let meter = MeterMap::from_manifest(data).unwrap_or_else(|error| {
            warnings.push(format!("Meter map: {error}"));
            MeterMap::default()
        });
        let mut end_beat: f64 = 0.0;
        let rows = array(&data["tracks"]);
        let tracks = rows
            .iter()
            .enumerate()
            .filter_map(|(index, track)| {
                let id = session.track_id(index)?;
                let title = track_title(track, index);
                let kind = match track["type"].as_i64().unwrap_or(0) {
                    0 => "Audio",
                    1 => "MIDI",
                    2 => "Return",
                    3 => "Group",
                    _ => "Unknown",
                };
                let audio = array(&track["audioClips"]).iter().map(|clip| {
                    let start = number(&clip["startBeat"], 0.0);
                    let reference = clip["sample"].as_str().unwrap_or_default();
                    let source_start = number(&clip["sourceOffsetFrames"], 0.0).max(0.0) as usize;
                    let source = assets
                        .waveforms
                        .get(reference)
                        .and_then(|wave| wave.as_ref().ok())
                        .map(|wave| (wave.frames as u64, wave.sample_rate));
                    let (start, end) = SessionMedia::arrangement_audio_extent(clip, &tempo, source)
                        .ok()
                        .flatten()
                        .map_or((start, start), |beats| (beats.start, beats.end));
                    let title = name(&clip["name"]).map(str::to_owned).unwrap_or_else(|| {
                        let source = name(&clip["source"]).unwrap_or(reference);
                        Path::new(source)
                            .file_name()
                            .and_then(|name| name.to_str())
                            .filter(|name| !name.is_empty())
                            .unwrap_or("Audio clip")
                            .to_owned()
                    });
                    Clip {
                        title,
                        start,
                        end,
                        active: clip["active"].as_bool().unwrap_or(true),
                        content: ClipContent::Audio {
                            reference: reference.into(),
                            source_start,
                            gain: number(&clip["gain"], 1.0),
                            reverse: clip["reversed"].as_bool().unwrap_or(false),
                        },
                    }
                });
                let midi =
                    array(&track["midiClips"])
                        .iter()
                        .enumerate()
                        .map(|(clip_index, clip)| {
                            let start = number(&clip["startBeat"], 0.0);
                            let end = start + number(&clip["lengthBeats"], 0.0).max(0.0);
                            let notes = document
                                .arrangement_midi_notes(index, clip_index)
                                .into_iter()
                                .flatten()
                                .map(|note| {
                                    let start =
                                        note.start.filter(|value| value.is_finite()).unwrap_or(0.0);
                                    let length = note
                                        .length
                                        .filter(|value| value.is_finite())
                                        .unwrap_or(0.0);
                                    let pitch = note
                                        .pitch
                                        .filter(|value| value.is_finite())
                                        .unwrap_or(60.0);
                                    Note {
                                        start,
                                        end: start + length.max(0.0),
                                        pitch: pitch.clamp(0.0, 127.0) as f32,
                                    }
                                })
                                .collect();
                            Clip {
                                title: name(&clip["name"]).unwrap_or("MIDI clip").into(),
                                start,
                                end,
                                active: clip["active"].as_bool().unwrap_or(true),
                                content: ClipContent::Midi(notes),
                            }
                        });
                let clips: Vec<_> = audio.chain(midi).collect();
                for clip in &clips {
                    end_beat = end_beat.max(clip.end);
                }
                Some(Track {
                    id,
                    number: index + 1,
                    color: track_palette_index(rows, index),
                    kind,
                    title,
                    clips,
                    volume: number(&track["volume"], 1.0),
                    pan: number(&track["pan"], 0.0),
                    mute: track["mute"].as_bool().unwrap_or(false),
                    solo: track["solo"].as_bool().unwrap_or(false),
                })
            })
            .collect();
        let automated_tempo = !session.tempo_overridden()
            && array(&data["master"]["automation"]).iter().any(|lane| {
                lane["target"].as_i64() == Some(6) && !array(&lane["points"]).is_empty()
            });
        Self {
            tracks,
            tempo,
            bars: meter.screen_bars(),
            meter,
            base_bpm: number(&data["transport"]["bpm"], 120.0),
            automated_tempo,
            end_beat,
            warnings,
        }
    }

    /// The arrangement grid and ruler. With automated tempo and no markers Nota draws them
    /// at the written 4n/d bar (ArrangementView.TimeAxis.cs 64-65).
    pub(crate) fn grid_meter(&self) -> &MeterMap {
        if self.tempo.has_tempo_lane() {
            &self.meter
        } else {
            &self.bars
        }
    }

    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == id)
    }
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn name(value: &Value) -> Option<&str> {
    value.as_str().filter(|name| !name.trim().is_empty())
}

pub(crate) fn track_title(track: &Value, index: usize) -> String {
    if let Some(title) = name(&track["name"]) {
        return title.to_owned();
    }
    let number = index + 1;
    match track["type"].as_i64().unwrap_or(0) {
        0 => format!("Audio {number}"),
        1 => {
            let instrument = &track["instrument"];
            let stage = ndms_session::DeviceKind::Instrument;
            match crate::devices_editor::builtin_kind(stage, instrument) {
                Some(-1) => name(&instrument["pluginName"]).map(str::to_owned),
                Some(kind @ (0 | 7)) => crate::devices_editor::registered_slug(stage, kind)
                    .map(crate::devices_editor::device_name),
                Some(19) => Some("External MIDI".into()),
                Some(20) => Some("Custom Instrument".into()),
                kind => kind
                    .and_then(|kind| u32::try_from(kind).ok())
                    .and_then(|kind| {
                        crate::arrangement::add_track::Instrument::Builtin(kind).name(|_| None)
                    }),
            }
            .unwrap_or_else(|| format!("Inst {number}"))
        }
        2 => {
            let slot = track["returnIndex"]
                .as_u64()
                .and_then(|slot| slot.checked_add(1))
                .unwrap_or(number as u64);
            format!("Return {slot}")
        }
        3 => "Group".into(),
        _ => format!("Track {number}"),
    }
}

pub(super) fn number(value: &Value, fallback: f64) -> f64 {
    value
        .as_f64()
        .filter(|value| value.is_finite())
        .unwrap_or(fallback)
}

/// Which channels of a [`Waveform`] one drawing shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channels {
    Both,
    Left,
    Right,
}

impl Channels {
    fn sides(self) -> std::ops::Range<usize> {
        match self {
            Self::Both => 0..2,
            Self::Left => 0..1,
            Self::Right => 1..2,
        }
    }
}

pub struct Waveform {
    pub sample_rate: u32,
    pub frames: usize,
    /// The file has a left and a right channel. A mono file fills both sides alike.
    pub(crate) stereo: bool,
    bin_frames: usize,
    peaks: Vec<[[f32; 2]; 2]>,
    squares: Vec<[f64; 2]>,
}

impl Waveform {
    pub(super) fn bin_size(frames: usize) -> usize {
        frames.div_ceil(8192).max(1)
    }

    fn empty(sample_rate: u32, frames: usize) -> Self {
        let bin_frames = Self::bin_size(frames);
        Self {
            sample_rate,
            frames,
            stereo: true,
            bin_frames,
            peaks: vec![[[f32::INFINITY, f32::NEG_INFINITY]; 2]; frames.div_ceil(bin_frames)],
            squares: vec![[0.0; 2]; frames.div_ceil(bin_frames)],
        }
    }

    pub(super) fn from_audio(audio: Audio) -> Self {
        Self::from_frames(audio.sample_rate, &audio.frames)
    }

    pub(super) fn from_frames(sample_rate: u32, frames: &[[f32; 2]]) -> Self {
        let mut wave = Self::empty(sample_rate, frames.len());
        wave.add_frames(0, frames);
        wave
    }

    pub(super) fn from_wav(path: &Path, cancelled: &AtomicBool) -> Result<Self, String> {
        let mut reader = File::open(path)
            .map_err(ndms_media::MediaError::from)
            .and_then(WavReader::open)
            .map_err(|error| error.to_string())?;
        let range = 0..reader.len();
        Self::read_wav_range(&mut reader, range, cancelled)
    }

    pub(super) fn read_wav_range(
        reader: &mut WavReader,
        range: std::ops::Range<usize>,
        cancelled: &AtomicBool,
    ) -> Result<Self, String> {
        let mut wave = Self::empty(reader.sample_rate(), range.len());
        wave.stereo = reader.channels() > 1;
        let mut block = [[0.0; 2]; 8192];
        for start in (0..wave.frames).step_by(block.len()) {
            if cancelled.load(Ordering::Relaxed) {
                return Err("Waveform load cancelled".into());
            }
            let len = block.len().min(wave.frames - start);
            let count = reader
                .read_frames(range.start + start, &mut block[..len])
                .map_err(|error| error.to_string())?;
            if count != len {
                return Err("Incomplete waveform range".into());
            }
            wave.add_frames(start, &block[..count]);
        }
        Ok(wave)
    }

    /// Passes every frame of a WAV file, in blocks, to `feed`.
    pub(super) fn read_wav(
        path: &Path,
        cancelled: &AtomicBool,
        feed: &mut dyn FnMut(&[[f32; 2]]),
    ) -> Result<(), String> {
        let mut reader = File::open(path)
            .map_err(ndms_media::MediaError::from)
            .and_then(WavReader::open)
            .map_err(|error| error.to_string())?;
        let mut block = [[0.0; 2]; 8192];
        let mut start = 0;
        while start < reader.len() {
            if cancelled.load(Ordering::Relaxed) {
                return Err("Waveform load cancelled".into());
            }
            let count = reader
                .read_frames(start, &mut block)
                .map_err(|error| error.to_string())?;
            if count == 0 {
                return Err("Incomplete waveform range".into());
            }
            feed(&block[..count]);
            start += count;
        }
        Ok(())
    }

    fn add_frames(&mut self, mut start: usize, mut frames: &[[f32; 2]]) {
        while !frames.is_empty() {
            let bin = start / self.bin_frames;
            let peaks = &mut self.peaks[bin];
            let squares = &mut self.squares[bin];
            let count = frames.len().min(self.bin_frames - start % self.bin_frames);
            let (chunk, remaining) = frames.split_at(count);
            for frame in chunk {
                for ((&sample, [low, high]), squares) in
                    frame.iter().zip(&mut *peaks).zip(&mut *squares)
                {
                    *low = low.min(sample);
                    *high = high.max(sample);
                    let sample = f64::from(sample);
                    *squares += sample * sample;
                }
            }
            start += count;
            frames = remaining;
        }
    }

    pub fn peaks(&self, start: usize, end: usize) -> [f32; 2] {
        let [low, high, _] = self.statistics(start, end);
        [low.min(0.0), high.max(0.0)]
    }

    pub(crate) fn smooth_channel_statistics(
        &self,
        channels: Channels,
        start: f64,
        end: f64,
    ) -> [f32; 3] {
        let width = self.bin_frames as f64;
        let first = start.floor() as usize;
        if end - start >= width || self.peaks.is_empty() {
            let end = (end.ceil() as usize).max(first.saturating_add(1));
            return self.channel_statistics(channels, first, end);
        }
        let at = start.midpoint(end);
        if at < 0.0 || at > self.frames as f64 {
            return [0.0; 3];
        }
        let center = |bin: usize| {
            let left = bin * self.bin_frames;
            (left as f64).midpoint((left + self.bin_frames).min(self.frames) as f64)
        };
        let last = self.peaks.len() - 1;
        let bin = ((at / width) as usize).min(last);
        let (left, right) = if at < center(bin) {
            (bin.saturating_sub(1), bin)
        } else {
            (bin, (bin + 1).min(last))
        };
        let at_bin = |bin: usize| {
            let start = bin * self.bin_frames;
            self.channel_statistics(channels, start, start + 1)
        };
        let a = at_bin(left);
        if left == right {
            return a;
        }
        let b = at_bin(right);
        let blend = ((at - center(left)) / (center(right) - center(left))) as f32;
        std::array::from_fn(|i| a[i] + blend * (b[i] - a[i]))
    }

    pub(crate) fn statistics(&self, start: usize, end: usize) -> [f32; 3] {
        self.channel_statistics(Channels::Both, start, end)
    }

    pub(crate) fn channel_statistics(
        &self,
        channels: Channels,
        start: usize,
        end: usize,
    ) -> [f32; 3] {
        let first = (start / self.bin_frames).min(self.peaks.len());
        let last = end.div_ceil(self.bin_frames).min(self.peaks.len());
        if first >= last {
            return [0.0; 3];
        }
        let sides = channels.sides();
        let [low, high] = self.peaks[first..last]
            .iter()
            .flat_map(|bin| &bin[sides.clone()])
            .fold([f32::INFINITY, f32::NEG_INFINITY], |[low, high], [a, b]| {
                [low.min(*a), high.max(*b)]
            });
        let frames = (last * self.bin_frames).min(self.frames) - first * self.bin_frames;
        let samples = sides.len() * frames;
        let squares = self.squares[first..last]
            .iter()
            .flat_map(|bin| &bin[sides.clone()])
            .sum::<f64>();
        [low, high, (squares / samples as f64).sqrt() as f32]
    }
}

pub(crate) struct ExportRackHost {
    pub track: usize,
    pub address: RackHostedAddress,
    pub plugin: PluginId,
}

fn required_export_rack_hosts(document: &ProjectDocument) -> Option<Vec<ExportRackHost>> {
    fn collect(
        rack: &RackState,
        track: usize,
        drum: Option<usize>,
        hosts: &mut Vec<ExportRackHost>,
    ) -> Option<()> {
        for (chain, branch) in rack.chains.iter().enumerate() {
            for (slot, child) in std::iter::once((None, &branch.instrument)).chain(
                branch
                    .effects
                    .iter()
                    .enumerate()
                    .map(|(slot, child)| (Some(slot), child)),
            ) {
                if child.bypassed {
                    continue;
                }
                if child.is_hosted_effect() {
                    hosts.push(ExportRackHost {
                        track,
                        address: RackHostedAddress { drum, chain, slot },
                        plugin: child.plugin_id.parse().ok()?,
                    });
                } else if slot.is_none()
                    && let Some(nested) = child.payload.rack()
                {
                    collect(nested, track, Some(chain), hosts)?;
                }
            }
        }
        Some(())
    }

    let mut hosts = Vec::new();
    for (track, row) in array(&document.manifest()["tracks"]).iter().enumerate() {
        let instrument = &row["instrument"];
        if row["type"] != 1 || instrument["bypassed"] == true || !row["frozenState"].is_null() {
            continue;
        }
        let kind = match instrument["kind"].as_i64() {
            Some(3) => RackKind::Instrument,
            Some(4) => RackKind::Drum,
            _ => continue,
        };
        let rack = ndms_racks::read_state(document, kind, instrument["state"].as_str()).ok()?;
        collect(&rack, track, None, &mut hosts)?;
    }
    Some(hosts)
}

// One slot per validation or playback request. Replacing a request detaches the old producer.
#[derive(Default)]
pub(crate) struct MosaicPreparation {
    pub(crate) latest: Arc<std::sync::Mutex<Option<(MosaicAddress, MosaicProgress)>>>,
}

impl MosaicPreparation {
    pub(crate) fn loader(&self, ctx: &Context, cancelled: &Arc<AtomicBool>) -> MosaicLoader {
        let latest = self.latest.clone();
        let ctx = ctx.clone();
        MosaicLoader::new(cancelled.clone(), move |address, progress| {
            *latest.lock().unwrap() = Some((address, progress));
            ctx.request_repaint();
        })
    }

    pub(crate) fn active(&self) -> Option<(MosaicAddress, MosaicProgress)> {
        self.latest
            .lock()
            .unwrap()
            .filter(|(_, p)| p.files_done < p.files_total)
    }
}

pub struct Assets {
    pub(crate) waveform_revision: u64,
    pub waveforms: HashMap<String, Result<Arc<Waveform>, String>>,
    pub validation: Option<Result<u64, String>>,
    /// Devices that play only the readable part of their saved state.
    pub(crate) damaged: DamagedDevices,
    pub(crate) export_rack_hosts: Option<Vec<ExportRackHost>>,
    incoming: mpsc::Receiver<AssetResult>,
    cancelled: Arc<AtomicBool>,
    pub(crate) mosaic: MosaicPreparation,
    streaming: bool,
}

enum AssetResult {
    Waveform(String, Result<Arc<Waveform>, String>),
    Validation(Result<Checked, String>, Option<Vec<ExportRackHost>>),
}

struct Checked {
    frames: u64,
    damaged: Vec<String>,
}

/// The engine's sentences about damaged devices, and whether the window has shown them.
#[derive(Default)]
pub(crate) struct DamagedDevices {
    pub notices: Vec<String>,
    unread: bool,
}

impl DamagedDevices {
    pub fn update(&mut self, notices: &[String]) {
        if self.notices != notices {
            self.notices = notices.to_vec();
            self.unread = !notices.is_empty();
        }
    }

    pub fn take_message(&mut self) -> Option<String> {
        let first = std::mem::take(&mut self.unread).then(|| self.notices.first())??;
        Some(match self.notices.len() - 1 {
            0 => first.clone(),
            1 => format!("{first} One more device is damaged."),
            more => format!("{first} {more} more devices are damaged."),
        })
    }
}

impl Assets {
    #[cfg(test)]
    pub fn load(document: &ProjectDocument, ctx: &Context) -> Self {
        Self::load_with_streaming(document, ctx, false)
    }

    pub(super) fn load_with_streaming(
        document: &ProjectDocument,
        ctx: &Context,
        enabled: bool,
    ) -> Self {
        let mut assets = Self::empty(enabled);
        assets.refresh(document, ctx);
        assets
    }

    pub(super) fn empty(streaming: bool) -> Self {
        let (_, incoming) = mpsc::channel();
        Self {
            waveform_revision: 0,
            waveforms: HashMap::new(),
            validation: None,
            damaged: DamagedDevices::default(),
            export_rack_hosts: None,
            incoming,
            cancelled: Arc::new(AtomicBool::new(false)),
            mosaic: MosaicPreparation::default(),
            streaming,
        }
    }

    #[cfg(test)]
    pub(super) fn streaming(&self) -> bool {
        self.streaming
    }

    pub(super) fn set_streaming(
        &mut self,
        enabled: bool,
        document: &ProjectDocument,
        ctx: &Context,
    ) {
        if self.streaming != enabled {
            self.streaming = enabled;
            self.refresh(document, ctx);
        }
    }

    pub fn refresh(&mut self, document: &ProjectDocument, ctx: &Context) {
        let session_samples = array(&document.manifest()["tracks"])
            .iter()
            .flat_map(|track| array(&track["sessionSlots"]))
            .filter_map(|slot| slot["audio"]["sample"].as_str());
        let takes = array(&document.manifest()["tracks"])
            .iter()
            .filter(|track| track["type"].as_u64().unwrap_or(0) == 0)
            .flat_map(|track| array(&track["takes"]))
            .filter_map(|take| take["sample"].as_str());
        let references: BTreeSet<_> = document
            .arrangement_sample_references()
            .chain(session_samples)
            .chain(takes)
            .filter(|reference| !reference.is_empty())
            .collect();
        self.waveforms
            .retain(|name, waveform| references.contains(name.as_str()) && waveform.is_ok());
        let references: Vec<_> = references
            .into_iter()
            .filter(|reference| !self.waveforms.contains_key(*reference))
            .map(str::to_owned)
            .collect();
        let (sender, incoming) = mpsc::channel();
        self.cancelled.store(true, Ordering::Relaxed);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.cancelled = Arc::clone(&cancelled);
        self.mosaic = MosaicPreparation::default();
        let mosaic = self.mosaic.loader(ctx, &cancelled);
        self.validation = None;
        self.export_rack_hosts = None;
        self.incoming = incoming;
        let document = document.clone();
        let ctx = ctx.clone();
        let streaming = self.streaming;
        std::thread::spawn(move || {
            for reference in references {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                let waveform = document
                    .resolve_sample(&reference)
                    .map_err(|error| error.to_string())
                    .and_then(|path| {
                        if streaming {
                            Waveform::from_wav(&path, &cancelled)
                        } else {
                            Audio::read_with_channels(&path)
                                .map(|(audio, channels)| Waveform {
                                    stereo: channels > 1,
                                    ..Waveform::from_audio(audio)
                                })
                                .map_err(|error| error.to_string())
                        }
                    })
                    .map(Arc::new);
                if cancelled.load(Ordering::Relaxed)
                    || sender
                        .send(AssetResult::Waveform(reference, waveform))
                        .is_err()
                {
                    return;
                }
                ctx.request_repaint();
            }
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            let export_rack_hosts = required_export_rack_hosts(&document);
            let result = crate::custom_devices::prepare_inactive(&document)
                .and_then(|document| {
                    let policy = if streaming {
                        StreamingPolicy::Disk
                    } else {
                        StreamingPolicy::Memory
                    };
                    let renderer = Renderer::prepare_with_mosaic_loading(
                        &document,
                        EXPORT_RATE,
                        #[cfg(any(
                            unix,
                            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                        ))]
                        Vec::new(),
                        &Default::default(),
                        policy,
                        LiveSources {
                            mosaic: Some(&mosaic),
                            warps: Some(&WarpStore::unheard()),
                        },
                    );
                    renderer.map_err(|error| error.to_string())
                })
                .map(|renderer| Checked {
                    frames: renderer.duration_frames(),
                    damaged: renderer.damaged_devices().to_vec(),
                });
            if !cancelled.load(Ordering::Relaxed)
                && sender
                    .send(AssetResult::Validation(result, export_rack_hosts))
                    .is_ok()
            {
                ctx.request_repaint();
            }
        });
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for result in self.incoming.try_iter() {
            changed = true;
            match result {
                AssetResult::Waveform(reference, peaks) => {
                    self.waveforms.insert(reference, peaks);
                    self.waveform_revision = self.waveform_revision.wrapping_add(1);
                }
                AssetResult::Validation(result, export_rack_hosts) => {
                    self.mosaic = MosaicPreparation::default();
                    let result = result.map(|checked| {
                        self.damaged.update(&checked.damaged);
                        checked.frames
                    });
                    self.validation = Some(result);
                    self.export_rack_hosts = export_rack_hosts;
                }
            }
        }
        changed
    }
}

impl Drop for Assets {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests;
