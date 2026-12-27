// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Wire shapes follow RemoteHub.State.cs at Nota ea4778c2.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use eframe::egui::Color32;
use ndms_effects::ParameterInfo;
use ndms_remote::{
    ClipContent, ClipPreview, ControlBinding, ControlDevice, ControlKnob, ControlPage, RemoteHub,
    TrackControls,
};
use ndms_session::{DeviceId, DeviceKind, ProjectSession, SessionTakeKind, Stamp, TrackId};
use serde_json::{Value, json};

use crate::{
    Workspace, playback::Playback, record::RemoteSlotTake, settings::SessionGridOrientation,
    song::Assets, studio::SessionSelection, theme,
};

use super::RemoteSessionPresentation;

const MAX_TRACKS: usize = 128;
const MAX_SCENES: usize = 128;
const RECORD_PREVIEW_INTERVAL: Duration = Duration::from_millis(250);

type ClipGrid = BTreeMap<(TrackId, usize), ClipPreview>;
type RecordingSlot = (TrackId, usize, bool);

#[derive(Default)]
pub(super) struct Presentation {
    controls: Option<Stamp>,
    packets: Option<(Stamp, Appearance, SceneStatus)>,
    clips: Option<((Stamp, u64), ClipGrid)>,
    live_clip: Option<(RecordingSlot, Instant)>,
}

#[derive(Default, PartialEq, Eq)]
struct SceneStatus {
    row: Option<usize>,
    active: Vec<(TrackId, usize)>,
    pending: Vec<(TrackId, usize)>,
    positions: BTreeMap<TrackId, u64>,
    selection: Option<SessionSelection>,
    orientation: SessionGridOrientation,
    recording: Option<RecordingSlot>,
}

// Light variants follow Nota Studio Light and Classic Ember Paper, with readable accent and warning text.
const THEME_COLORS: [(&str, Color32, [&str; 2]); 22] = [
    ("BgApp", theme::BASE, ["#C9CBCF", "#DCD6C5"]),
    ("Panel", theme::PANEL, ["#E4E5E7", "#EAE5D7"]),
    ("SurfaceHover", theme::SELECTED, ["#F7F8F9", "#E7E1D0"]),
    ("BgSunken", theme::WELL, ["#D6D8DB", "#E4DFD1"]),
    ("SurfaceRaised", theme::CONTROL, ["#EEEFF1", "#F8F5EC"]),
    ("BgWork", theme::CANVAS, ["#C9CBCF", "#E6E1D3"]),
    ("TextPrimary", theme::INK, ["#16171A", "#241F17"]),
    ("TextHeading", theme::INK, ["#0E0F11", "#1A150E"]),
    ("TextStrong", theme::INK, ["#282A2E", "#3E382C"]),
    ("TextSecondary", theme::MUTED, ["#3A3D42", "#5E5849"]),
    ("TextMuted", theme::MUTED, ["#4F535A", "#625B50"]),
    ("TextTertiary", theme::SUBTLE, ["#65696F", "#7E786C"]),
    ("Rule", theme::LINE, ["#B3B6BB", "#BDB5A0"]),
    ("Accent", theme::AMBER, ["#784000", "#5C3C04"]),
    ("AccentSoft", theme::AMBER_WELL, ["#FBE3C4", "#F2E4C4"]),
    ("Warning", theme::WARNING, ["#704800", "#66520C"]),
    ("Danger", theme::DANGER, ["#B3262C", "#B13E33"]),
    ("DangerBright", theme::DANGER, ["#9C1F24", "#A3391B"]),
    ("Record", theme::DANGER, ["#B3262C", "#B54A32"]),
    ("Success", theme::GREEN, ["#22692B", "#2C7A3E"]),
    ("Solo", theme::SOLO, ["#3F78B8", "#3E6288"]),
    ("Mute", theme::MUTED, ["#E0A030", "#837010"]),
];

#[derive(PartialEq, Eq)]
struct Appearance {
    classic: bool,
    skin: Option<([Color32; THEME_COLORS.len()], [u8; 2])>,
    track_colors: [Color32; 9],
}

impl Appearance {
    fn new(classic: bool, skin_radii: Option<[u8; 2]>) -> Self {
        Self {
            classic,
            skin: skin_radii.map(|radii| {
                (
                    THEME_COLORS.map(|(_, stock, _)| theme::worn_surface(stock, classic)),
                    radii,
                )
            }),
            track_colors: std::array::from_fn(theme::track_color),
        }
    }
}

impl Presentation {
    pub(super) fn update(
        &mut self,
        hub: &RemoteHub,
        workspace: &Workspace,
        playback: &Playback,
        classic: bool,
        skin_radii: Option<[u8; 2]>,
        RemoteSessionPresentation {
            selection,
            orientation,
            take,
        }: RemoteSessionPresentation<'_>,
    ) {
        let session = &workspace.session;
        let stamp = session.stamp();
        if self.controls != Some(stamp) {
            hub.set_controls(stamp, device_controls(session));
            self.controls = Some(stamp);
        }
        let appearance = Appearance::new(classic, skin_radii);
        let appearance_changed = self
            .packets
            .as_ref()
            .is_none_or(|(was, previous, _)| *was != stamp || *previous != appearance);
        if appearance_changed {
            let colors = workspace
                .song
                .tracks
                .iter()
                .take(MAX_TRACKS)
                .map(|track| {
                    (
                        track.id,
                        css(appearance.track_colors[track.color % appearance.track_colors.len()]),
                    )
                })
                .collect();
            hub.set_track_colors(stamp, colors);
        }
        let recording = take
            .as_ref()
            .map(|take| (take.plan.track, take.plan.scene, take.pending));
        if hub.has_scenes_clients() {
            let revision = (stamp, workspace.assets.waveform_revision);
            let clips_changed =
                appearance_changed || self.clips.as_ref().is_none_or(|(was, _)| *was != revision);
            if clips_changed {
                self.clips = Some((revision, clip_previews(session, &workspace.assets)));
            }
            let take_changed = recording != self.live_clip.as_ref().map(|(slot, _)| *slot);
            let preview_due = self
                .live_clip
                .as_ref()
                .is_some_and(|((_, _, pending), updated)| {
                    !pending && updated.elapsed() >= RECORD_PREVIEW_INTERVAL
                });
            if clips_changed || take_changed || preview_due {
                let (_, clips) = self.clips.as_ref().expect("current clip grid");
                let live = take.as_ref().and_then(|take| {
                    let input = take.preview();
                    if input.is_none() && !take.pending && !take_changed && !clips_changed {
                        return None;
                    }
                    recording_clip(session, take, input)
                });
                if take.is_none() || live.is_some() || clips_changed || take_changed {
                    let mut clips = clips.clone();
                    if let Some((key, clip)) = live {
                        clips.insert(key, clip);
                    }
                    hub.set_session_previews(stamp, clips);
                    self.live_clip = recording.map(|slot| (slot, Instant::now()));
                }
            }
        }
        let runtime = playback.studio_runtime(session, false);
        let mut status = SceneStatus {
            selection,
            orientation,
            recording,
            ..Default::default()
        };
        if let Ok(launch) = &runtime.launch {
            status.row = launch.pending_scene;
            if let Some(slots) = &launch.slots {
                status.active.clone_from(&slots.active);
                status.pending.clone_from(&slots.pending);
                status.positions = playback.remote_slot_positions(session);
            }
        }
        if !appearance_changed
            && self
                .packets
                .as_ref()
                .is_some_and(|previous| previous.2 == status)
        {
            return;
        }
        hub.set_presentation(
            stamp.generation,
            &[theme_packet(&appearance), scene_packet(session, &status)],
        );
        self.packets = Some((stamp, appearance, status));
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn has_controls(&self) -> bool {
        self.controls.is_some()
    }
}

fn css(color: Color32) -> String {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}

fn theme_entry(
    name: &str,
    dark: bool,
    classic: bool,
    colors: [String; THEME_COLORS.len()],
    radii: [u8; 2],
) -> Value {
    let colors: BTreeMap<_, _> = THEME_COLORS
        .iter()
        .zip(colors)
        .map(|(&(token, ..), color)| (token, color))
        .collect();
    let [card, field] = radii;
    json!({"name": name, "dark": dark, "c": colors, "r": {
        "card":card, "group":if classic {card} else {card.min(7)}, "field":field,
        "cell":field, "valueBar":field, "switch":field.min(3), "fine":field.min(2)
    }})
}

fn theme_packet(appearance: &Appearance) -> Value {
    let stock_dark = |name, classic| {
        let (card, field) = theme::corner_radii(classic);
        let colors = THEME_COLORS.map(|(_, stock, _)| css(theme::surface(stock, classic)));
        theme_entry(name, true, classic, colors, [card, field])
    };
    let mut themes = json!({
        "ndms-studio":stock_dark("NDMS Studio", false),
        "ndms-classic":stock_dark("NDMS Classic", true)
    });
    let classic = appearance.classic;
    let (dark, light, light_name) = if classic {
        ("ndms-classic", "ndms-classic-light", "NDMS Classic Light")
    } else {
        ("ndms-studio", "ndms-studio-light", "NDMS Studio Light")
    };
    let light_colors =
        THEME_COLORS.map(|(_, _, variants)| variants[usize::from(classic)].to_owned());
    let (card, field) = theme::corner_radii(classic);
    themes[light] = theme_entry(light_name, false, classic, light_colors, [card, field]);
    let active = if let Some((colors, radii)) = appearance.skin {
        themes["ndms-skin"] = theme_entry("NDMS skin", true, classic, colors.map(css), radii);
        "ndms-skin"
    } else {
        dark
    };
    json!({"t":"theme","on":active,"dark":dark,"light":light,
        "ink":["#17181A","#FFFFFF"], "th":themes})
}

fn scene_count(session: &ProjectSession) -> usize {
    session.document().manifest()["sceneCount"]
        .as_u64()
        .unwrap_or(8)
        .min(MAX_SCENES as u64) as usize
}

fn scene_packet(session: &ProjectSession, status: &SceneStatus) -> Value {
    let tracks = array(&session.document().manifest()["tracks"]);
    let count = scene_count(session);
    let mut rows = Vec::new();
    for (index, track) in tracks.iter().take(MAX_TRACKS).enumerate() {
        let Some(id) = session.track_id(index) else {
            continue;
        };
        let kind = track["type"].as_i64().unwrap_or(0);
        if kind == 2 {
            continue;
        }
        if kind == 3 {
            rows.push(json!({"id":id,"c":[]}));
            continue;
        }
        let waiting = status
            .pending
            .iter()
            .find_map(|&(track, scene)| (track == id && scene < count).then_some(scene));
        let mut slots = vec![(0, 0.0, 0.0); count];
        for slot in array(&track["sessionSlots"]) {
            let Some(scene) = slot_index(slot, count) else {
                continue;
            };
            let state = if status.active.contains(&(id, scene)) {
                3
            } else if waiting == Some(scene) {
                2
            } else {
                1
            };
            let duration = clip_length(slot);
            let progress = if state == 3 && duration > 0.0 {
                let position = status.positions.get(&id).copied().unwrap_or_default();
                (position as f64 / 1000.0 / duration).clamp(0.0, 1.0)
            } else {
                0.0
            };
            slots[scene] = (state, rounded(duration, 100.0), rounded(progress, 1000.0));
        }
        if let Some((_, scene, pending)) = status
            .recording
            .filter(|&(track, scene, _)| track == id && scene < count)
        {
            slots[scene] = (if pending { 5 } else { 4 }, 0.0, 0.0);
        }
        let mut row = json!({"id":id,"c":slots});
        if let Some(scene) = waiting {
            row["w"] = json!(scene);
        }
        rows.push(row);
    }
    let queued: Vec<_> = status.row.filter(|&row| row < count).into_iter().collect();
    let selection = match status.selection {
        Some(SessionSelection::Scene(scene)) if scene < count => json!({"row":scene}),
        Some(SessionSelection::Slot { track, scene })
            if scene < count && rows.iter().any(|row| row["id"] == json!(track)) =>
        {
            json!({"id":track,"i":scene})
        }
        _ => Value::Null,
    };
    let mut packet = json!({"t":"ses","n":count,"tr":rows,"q":queued,"sel":selection});
    if status.orientation == SessionGridOrientation::Across {
        packet["ax"] = json!("across");
    }
    packet
}

fn slot_index(slot: &Value, count: usize) -> Option<usize> {
    slot.as_object()?;
    let index = slot["scene"]
        .as_u64()
        .or_else(|| slot["scene"].is_null().then_some(0))?;
    (index < count as u64).then_some(index as usize)
}

fn clip_length(slot: &Value) -> f64 {
    slot["lengthBeats"]
        .as_f64()
        .or_else(|| ndms_session::warped_audio_length(&slot["audio"], None).ok())
        .filter(|length| *length > 0.0)
        .unwrap_or(if slot["audio"].is_null() { 4.0 } else { 0.0 })
}

fn rounded(value: f64, scale: f64) -> f64 {
    if value.abs() > f64::MAX / scale {
        value
    } else {
        (value * scale).round_ties_even() / scale
    }
}

fn clip_previews(session: &ProjectSession, assets: &Assets) -> ClipGrid {
    let tracks = array(&session.document().manifest()["tracks"]);
    let count = scene_count(session);
    let mut grid = BTreeMap::new();
    for (index, track) in tracks.iter().take(MAX_TRACKS).enumerate() {
        let Some(id) = session.track_id(index) else {
            continue;
        };
        if matches!(track["type"].as_i64(), Some(2 | 3)) {
            continue;
        }
        for slot in array(&track["sessionSlots"]) {
            let Some(scene) = slot_index(slot, count) else {
                continue;
            };
            let audio = &slot["audio"];
            let duration = clip_length(slot);
            let title = slot["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .or_else(|| audio["name"].as_str().filter(|name| !name.is_empty()));
            let title = title.map_or_else(|| slot_title(track, index, scene), str::to_owned);
            let color = slot["color"]
                .as_u64()
                .or_else(|| track["colorIndex"].as_u64())
                .unwrap_or(index as u64);
            let color = theme::track_color(color as usize);
            let content = if audio.is_null() {
                ClipContent::Notes(note_bars(array(&slot["notes"]), duration))
            } else {
                ClipContent::Peaks(audio_peaks(assets, audio))
            };
            grid.insert(
                (id, scene),
                ClipPreview::new(
                    &title,
                    [color.r(), color.g(), color.b()],
                    rounded(duration, 100.0),
                    false,
                    content,
                ),
            );
        }
    }
    grid
}

fn slot_title(track: &Value, index: usize, scene: usize) -> String {
    let numbered = format!("Track {}", index + 1);
    let name = track["name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .unwrap_or(&numbered);
    format!("{name} {}", scene + 1)
}

fn recording_clip(
    session: &ProjectSession,
    take: &RemoteSlotTake<'_>,
    input: Option<(ndms_recording::TakePreview, u64)>,
) -> Option<((TrackId, usize), ClipPreview)> {
    let plan = take.plan;
    let index = session.track_index(plan.track)?;
    if index >= MAX_TRACKS || plan.scene >= scene_count(session) {
        return None;
    }
    let track = &session.document().manifest()["tracks"][index];
    let color = theme::track_color(track["colorIndex"].as_u64().unwrap_or(index as u64) as usize);
    let (length, content) = if let Some((preview, frame)) = input {
        let tempo = session.playback_tempo().ok()?;
        let relative_beat = |frame: u64| {
            let frame = frame
                .saturating_sub(plan.count_in_frames)
                .max(plan.start_frame);
            (tempo.frame_to_beat(frame, plan.rate) - plan.start_beat).max(0.0)
        };
        let duration = relative_beat(frame);
        match plan.kind {
            SessionTakeKind::Audio => (
                duration,
                ClipContent::Peaks(normalize_peaks(preview.peaks())),
            ),
            SessionTakeKind::Midi => {
                let notes = preview.notes().iter().map(|note| {
                    (
                        note.pitch,
                        relative_beat(note.start),
                        relative_beat(note.end.unwrap_or(frame)),
                    )
                });
                let end = notes.clone().map(|(_, _, end)| end).fold(0.0, f64::max);
                let length = (((end + 1e-6) / 4.0).ceil() * 4.0).max(4.0);
                let length = plan
                    .clip_length(&tempo, frame.saturating_sub(plan.count_in_frames))
                    .map_or(length, |limit| length.min(limit));
                let bars = preview_note_bars(
                    notes.map(|(pitch, start, end)| (pitch, start, end - start)),
                    length,
                );
                (length, ClipContent::Notes(bars))
            }
        }
    } else {
        match plan.kind {
            SessionTakeKind::Audio => (0.0, ClipContent::Peaks(Vec::new())),
            SessionTakeKind::Midi => (4.0, ClipContent::Notes(Vec::new())),
        }
    };
    Some((
        (plan.track, plan.scene),
        ClipPreview::new(
            &slot_title(track, index, plan.scene),
            [color.r(), color.g(), color.b()],
            rounded(length, 100.0),
            true,
            content,
        ),
    ))
}

fn note_bars(notes: &[Value], length: f64) -> Vec<(u8, u8, u8)> {
    preview_note_bars(
        notes.iter().filter_map(|note| {
            Some((
                u8::try_from(note["pitch"].as_u64()?).ok()?,
                note["start"].as_f64().unwrap_or_default(),
                note["length"].as_f64().unwrap_or_default(),
            ))
        }),
        length,
    )
}

fn preview_note_bars(
    notes: impl Iterator<Item = (u8, f64, f64)>,
    length: f64,
) -> Vec<(u8, u8, u8)> {
    let mut pitches = [0u64; 128];
    for (pitch, start, duration) in notes {
        if pitch >= 128 {
            continue;
        }
        if length <= 0.0 || start >= length || duration <= 0.0 {
            continue;
        }
        let end = start + duration;
        let start_bin = (start / length * 64.0).floor().clamp(0.0, 63.0) as u32;
        let end_bin = (end.min(length) / length * 64.0)
            .ceil()
            .clamp(f64::from(start_bin + 1), 64.0) as u32;
        let width = end_bin - start_bin;
        pitches[pitch as usize] |= (u64::MAX >> (64 - width)) << start_bin;
    }
    let mut bars = Vec::new();
    for start in 0..64 {
        for (pitch, bits) in pitches.iter_mut().enumerate() {
            if bits.trailing_zeros() == start {
                let width = (*bits >> start).trailing_ones();
                bars.push((start as u8, width as u8, pitch as u8));
                *bits &= !((u64::MAX >> (64 - width)) << start);
                if bars.len() == 128 {
                    return bars;
                }
            }
        }
    }
    bars
}

fn audio_peaks(assets: &Assets, clip: &Value) -> Vec<u8> {
    let Some(wave) = clip["sample"]
        .as_str()
        .and_then(|reference| assets.waveforms.get(reference))
        .and_then(|wave| wave.as_ref().ok())
    else {
        return Vec::new();
    };
    let base = clip["sourceOffsetFrames"]
        .as_u64()
        .unwrap_or(0)
        .min(wave.frames as u64) as usize;
    let available = wave.frames - base;
    let length = clip["lengthFrames"]
        .as_u64()
        .filter(|&frames| frames > 0)
        .map_or(available, |frames| frames.min(available as u64) as usize);
    let Some(windows) = audio_windows(clip, base, length) else {
        return Vec::new();
    };
    let mut values: Vec<_> = windows
        .windows(2)
        .map(|span| {
            let [low, high] = wave.peaks(span[0], span[1]);
            low.abs().max(high.abs())
        })
        .collect();
    if clip["reversed"].as_bool() == Some(true) {
        values.reverse();
    }
    normalize_peaks(&values)
}

fn normalize_peaks(values: &[f32]) -> Vec<u8> {
    let max = values.iter().copied().fold(1e-6_f32, f32::max);
    values
        .iter()
        .map(|peak| (peak / max * 99.0).round_ties_even() as u8)
        .collect()
}

fn audio_windows(clip: &Value, base: usize, length: usize) -> Option<Vec<usize>> {
    const PEAKS: usize = 48;
    let warped = clip["warpEnabled"]
        .as_i64()
        .is_some_and(|enabled| enabled != 0)
        || clip["warpEnabled"].as_bool() == Some(true);
    let markers = array(&clip["warpMarkers"]);
    if warped
        && markers.len() >= 2
        && let Some(beats) = clip["warpBeats"].as_f64().filter(|b| *b > 0.0)
    {
        let markers: Vec<_> = markers
            .iter()
            .map(|marker| Some((marker["beat"].as_f64()?, marker["src"].as_f64()?)))
            .collect::<Option<_>>()?;
        if !markers
            .windows(2)
            .all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1)
        {
            return None;
        }
        let end = clip["warpPlayEnd"]
            .as_f64()
            .filter(|end| *end > 0.0)
            .unwrap_or(beats)
            .min(beats);
        let start = clip["warpPlayStart"]
            .as_f64()
            .unwrap_or(0.0)
            .clamp(0.0, end);
        return Some(
            (0..=PEAKS)
                .map(|i| {
                    let beat = start + (end - start) * i as f64 / PEAKS as f64;
                    let j = markers.partition_point(|&(at, _)| at < beat);
                    if j == 0 {
                        return markers[0].1 as usize;
                    }
                    if j == markers.len() {
                        return markers[j - 1].1 as usize;
                    }
                    let (a, x) = markers[j - 1];
                    let (b, y) = markers[j];
                    (x + (beat - a) / (b - a) * (y - x)).round() as usize
                })
                .collect(),
        );
    }
    let buckets = length.min(PEAKS);
    (buckets > 0).then(|| {
        (0..=buckets)
            .map(|i| base + i * (length / buckets))
            .collect()
    })
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn knob(
    device: DeviceId,
    parameter: usize,
    name: String,
    value: f64,
    min: f64,
    max: f64,
    automated: bool,
) -> ControlKnob {
    let normalized = ((value - min) / (max - min)).clamp(0.0, 1.0);
    ControlKnob {
        name,
        normalized,
        text: format!("{:.0}%", normalized * 100.0),
        automated,
        binding: ControlBinding::DeviceParameter {
            device,
            parameter,
            min,
            max,
        },
    }
}

fn pages(knobs: Vec<ControlKnob>) -> Vec<ControlPage> {
    let mut result = Vec::new();
    let mut source = knobs.into_iter();
    loop {
        let knobs: Vec<_> = source.by_ref().take(8).collect();
        if knobs.is_empty() {
            break;
        }
        result.push(ControlPage {
            name: format!("Page {}", result.len() + 1),
            knobs,
        });
    }
    result
}

fn rack(session: &ProjectSession, id: DeviceId, name: String) -> Option<ControlDevice> {
    let state = session.rack_state(id).ok()?;
    let knobs = state
        .macro_values
        .into_iter()
        .zip(state.macro_names)
        .enumerate()
        .map(|(index, (value, name))| ControlKnob {
            name: if name.is_empty() {
                format!("Macro {}", index + 1)
            } else {
                name.chars().take(80).collect()
            },
            normalized: f64::from(value),
            text: format!("{:.0}%", value * 100.0),
            automated: false,
            binding: ControlBinding::RackMacro { device: id, index },
        })
        .collect();
    Some(ControlDevice {
        name,
        pages: vec![ControlPage {
            name: "Macros".into(),
            knobs,
        }],
    })
}

fn device_controls(session: &ProjectSession) -> Vec<TrackControls> {
    array(&session.document().manifest()["tracks"])
        .iter()
        .take(MAX_TRACKS)
        .enumerate()
        .filter_map(|(track_index, row)| {
            if matches!(row["type"].as_i64(), Some(2 | 3)) {
                return None;
            }
            let track = session.track_id(track_index)?;
            let mut devices = Vec::new();
            let mut xy = None;
            let instrument = &row["instrument"];
            if let Some(id) = session.device_id(track, DeviceKind::Instrument, 0) {
                if let Some(device) = rack(session, id, "Instrument Rack".into()) {
                    devices.push(device);
                } else if let Some(kind) = instrument["kind"].as_i64()
                    && let Some(registration) = ndms_instruments::REGISTRATIONS
                        .iter()
                        .find(|item| i64::from(item.kind) == kind)
                    && let Ok(values) =
                        ndms_instruments::read_parameter_values(session.document(), instrument)
                {
                    let knobs: Vec<_> = registration
                        .parameters
                        .iter()
                        .zip(values)
                        .enumerate()
                        .map(|(index, (parameter, value))| {
                            knob(
                                id,
                                index,
                                parameter.id.into(),
                                f64::from(value),
                                0.0,
                                1.0,
                                false,
                            )
                        })
                        .collect();
                    if registration.slug == "flux" {
                        let axis = |parameter: &str, name: &str| {
                            let mut control =
                                knobs.iter().find(|knob| knob.name == parameter)?.clone();
                            control.name = name.into();
                            Some(control)
                        };
                        if let (Some(x), Some(y)) =
                            (axis("vecx", "Vector X"), axis("vecy", "Vector Y"))
                        {
                            xy = Some(("Nota Flux".into(), [x, y]));
                        }
                    }
                    devices.push(ControlDevice {
                        name: registration.slug.into(),
                        pages: pages(knobs),
                    });
                }
            }
            for (index, effect) in array(&row["devices"]).iter().take(32).enumerate() {
                let Some(id) = session.device_id(track, DeviceKind::Audio, index) else {
                    continue;
                };
                let Some(kind) = effect["builtinKind"]
                    .as_u64()
                    .and_then(|kind| u32::try_from(kind).ok())
                else {
                    continue;
                };
                if kind == 5 {
                    if let Some(device) = rack(session, id, "Effect Rack".into()) {
                        devices.push(device);
                    }
                    continue;
                }
                let Some(metadata) = ndms_effects::builtin_parameters(kind) else {
                    continue;
                };
                let name = effect["name"]
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .or_else(|| ndms_effects::builtin_id(kind))
                    .unwrap_or("Effect")
                    .chars()
                    .take(80)
                    .collect::<String>();
                let knobs: Vec<_> = metadata
                    .iter()
                    .enumerate()
                    .filter(|(_, parameter)| {
                        parameter.flags
                            & (ParameterInfo::EDITOR_VIEW
                                | ParameterInfo::DISPLAY_STATE
                                | ParameterInfo::CONFIG)
                            == 0
                            && parameter.minimum < parameter.maximum
                    })
                    .map(|(parameter, info)| {
                        knob(
                            id,
                            parameter,
                            info.name.into(),
                            effect["params"][parameter]
                                .as_f64()
                                .unwrap_or(f64::from(info.default)),
                            f64::from(info.minimum),
                            f64::from(info.maximum),
                            false,
                        )
                    })
                    .collect();
                if kind == 7 && xy.is_none() {
                    let x = knobs.iter().find(|knob| knob.name == "Freq").cloned();
                    let y = knobs.iter().find(|knob| knob.name == "Res").cloned();
                    if let (Some(x), Some(y)) = (x, y) {
                        xy = Some((name.clone(), [x, y]));
                    }
                }
                if !knobs.is_empty() {
                    devices.push(ControlDevice {
                        name,
                        pages: pages(knobs),
                    });
                }
            }
            Some(TrackControls { track, devices, xy })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;

    use super::*;

    fn project() -> ProjectSession {
        ProjectSession::new(ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,
            "sceneCount":3,
            "tracks":[
                {"type":3,"name":"Group"},
                {"type":1,"name":"Synth","groupId":0,"instrument":{"kind":-2},
                    "devices":[{"builtinKind":7,"params":[0.0,0.6,0.2]}],
                    "sessionSlots":[{"scene":0,"lengthBeats":2,"notes":[]},{"scene":1,"lengthBeats":4,"notes":[]}]},
                {"type":2,"name":"Return"}
            ],
            "transport":{"bpm":120}
        })).unwrap())
    }

    #[test]
    fn scene_wire_follows_runtime_and_does_not_include_returns() {
        let session = project();
        let track = session.track_id(1).unwrap();
        let packet = scene_packet(
            &session,
            &SceneStatus {
                row: Some(1),
                active: vec![(track, 0)],
                pending: vec![(track, 1)],
                positions: BTreeMap::from([(track, 500)]),
                selection: Some(SessionSelection::Slot { track, scene: 1 }),
                ..Default::default()
            },
        );
        assert_eq!(packet["q"], json!([1]));
        assert_eq!(packet["sel"], json!({"id":track,"i":1}));
        assert_eq!(packet["tr"].as_array().unwrap().len(), 2);
        assert_eq!(packet["tr"][0]["c"], json!([]));
        assert!(packet.get("ax").is_none());
        assert_eq!(packet["tr"][1]["w"], 1);
        assert_eq!(
            packet["tr"][1]["c"],
            json!([[3, 2.0, 0.25], [2, 4.0, 0.0], [0, 0.0, 0.0]])
        );
    }

    #[test]
    fn scene_wire_carries_live_host_axis_and_the_recording_slot_lifecycle() {
        let session = project();
        let track = session.track_id(1).unwrap();
        let other = session.track_id(0).unwrap();
        let mut status = SceneStatus {
            orientation: SessionGridOrientation::Across,
            recording: Some((track, 2, true)),
            ..Default::default()
        };
        let pending = scene_packet(&session, &status);
        assert_eq!(pending["ax"], "across");
        assert_eq!(pending["tr"][0], json!({"id":other,"c":[]}));
        assert_eq!(
            pending["tr"][1]["c"],
            json!([[1, 2.0, 0.0], [1, 4.0, 0.0], [5, 0.0, 0.0]])
        );
        status.recording = Some((track, 2, false));
        assert_eq!(scene_packet(&session, &status)["tr"][1]["c"][2][0], 4);
        status.recording = None;
        status.orientation = SessionGridOrientation::Down;
        let finished = scene_packet(&session, &status);
        assert!(finished.get("ax").is_none());
        assert_eq!(finished["tr"][1]["c"][2][0], 0);
    }

    #[test]
    fn renderer_position_is_the_slot_clock_and_scene_selection_replaces_slot_selection() {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"sceneCount":3,"transport":{"bpm":120},
                    "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[
                        {"scene":0,"lengthBeats":2,"notes":[{"pitch":60,"start":0,"length":0.25}]}
                    ]}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        renderer.seek(96_000);
        renderer.queue_slot_immediate(0, 0).unwrap();
        renderer.render(12_000, 256).unwrap();
        let beat = renderer.active_slot_position(0).unwrap();
        let packet = scene_packet(
            &session,
            &SceneStatus {
                active: vec![(track, 0)],
                positions: BTreeMap::from([(track, (beat * 1000.0).round() as u64)]),
                selection: Some(SessionSelection::Scene(2)),
                ..Default::default()
            },
        );
        assert_eq!(packet["tr"][0]["c"][0], json!([3, 2.0, 0.25]));
        assert_eq!(packet["sel"], json!({"row":2}));
    }

    #[test]
    fn midi_preview_merges_adjacent_bars_and_limits_density() {
        let notes = json!([
            {"pitch":60,"start":0.0,"length":0.25},
            {"pitch":62,"start":0.125,"length":0.125},
            {"pitch":60,"start":0.25,"length":0.25},
            {"pitch":64,"start":3.99,"length":1.0},
            {"pitch":67,"start":4.0,"length":1.0}
        ]);
        assert_eq!(
            note_bars(array(&notes), 4.0),
            [(0, 8, 60), (2, 2, 62), (63, 1, 64)]
        );
        let dense: Vec<_> = (0..128)
            .flat_map(|pitch| {
                [0.0, 2.0].map(|start| json!({"pitch":pitch,"start":start,"length":0.25}))
            })
            .collect();
        let bars = note_bars(&dense, 4.0);
        assert_eq!(bars.len(), 128);
        assert_eq!(bars[127], (0, 4, 127));
    }

    #[test]
    fn audio_preview_uses_trim_reverse_and_warp_without_sharing_source_metadata() {
        let mut assets = Assets::empty(false);
        let wave = crate::song::Waveform::from_audio(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.0, 0.0], [0.4, -0.7], [-1.0, 0.0], [0.25, 0.0]],
        });
        assets.waveforms.insert(
            "synthetic-private.wav".into(),
            Ok(std::sync::Arc::new(wave)),
        );
        let audio = json!({"sample":"synthetic-private.wav","sourceOffsetFrames":1,
            "lengthFrames":3,"reversed":true});
        assert_eq!(audio_peaks(&assets, &audio), [25, 99, 69]);
        let empty = json!({"sample":"missing.wav"});
        assert!(audio_peaks(&assets, &empty).is_empty());
        let warp = json!({"warpEnabled":1,"warpBeats":4,"warpPlayStart":1,"warpPlayEnd":3,
            "warpMarkers":[{"beat":0,"src":0},{"beat":2,"src":100},{"beat":4,"src":300}]});
        let bounds = audio_windows(&warp, 0, 300).unwrap();
        assert_eq!((bounds[0], bounds[24], bounds[48]), (50, 100, 200));
    }

    #[test]
    fn theme_and_xy_are_derived_from_the_current_host_and_device() {
        let session = project();
        let track = session.track_id(1).unwrap();
        let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let grids = device_controls(&session);
        let grid = grids.iter().find(|grid| grid.track == track).unwrap();
        let (name, xy) = grid.xy.as_ref().unwrap();
        assert_eq!(name, "auto-filter");
        assert_eq!(xy[0].name, "Freq");
        assert_eq!(xy[1].name, "Res");
        for knob in xy {
            assert!(
                matches!(knob.binding, ControlBinding::DeviceParameter { device, .. } if device == id)
            );
        }
        assert_eq!(
            theme_packet(&Appearance::new(false, None))["on"],
            "ndms-studio"
        );
        let classic = theme_packet(&Appearance::new(true, None));
        assert_eq!(classic["on"], "ndms-classic");
        assert_eq!(classic["th"]["ndms-classic"]["r"]["card"], 3);
        assert_eq!(classic["th"]["ndms-classic"]["c"]["BgApp"], "#0B0A09");
        assert_eq!(classic["th"]["ndms-studio"]["c"]["Accent"], "#FFB775");
        assert_eq!(classic["ink"], json!(["#17181A", "#FFFFFF"]));
    }
    #[test]
    fn remote_xy_prefers_flux_vector_to_the_tracks_auto_filter() {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[{"type":1,"instrument":{"kind":11},
                        "devices":[{"builtinKind":7,"params":[0.0,0.6,0.2]}]}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let instrument = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let controls = device_controls(&session);
        let (name, axes) = controls[0].xy.as_ref().unwrap();
        assert_eq!(name, "Nota Flux");
        assert_eq!(
            [axes[0].name.as_str(), axes[1].name.as_str()],
            ["Vector X", "Vector Y"]
        );
        for (index, knob) in axes.iter().enumerate() {
            assert_eq!(
                knob.binding,
                ControlBinding::DeviceParameter {
                    device: instrument,
                    parameter: index,
                    min: 0.0,
                    max: 1.0,
                }
            );
        }
    }

    #[test]
    fn follow_phone_uses_the_light_and_dark_picks_for_each_desktop_look() {
        for (classic, dark_id, dark_bg, light_id, light_bg) in [
            (
                false,
                "ndms-studio",
                "#141619",
                "ndms-studio-light",
                "#C9CBCF",
            ),
            (
                true,
                "ndms-classic",
                "#0B0A09",
                "ndms-classic-light",
                "#DCD6C5",
            ),
        ] {
            let packet = theme_packet(&Appearance::new(classic, None));
            assert_eq!(packet["on"], dark_id);
            assert_eq!(packet["dark"], dark_id);
            assert_eq!(packet["th"][dark_id]["dark"], true);
            assert_eq!(packet["th"][dark_id]["c"]["BgApp"], dark_bg);
            assert_eq!(packet["light"], light_id);
            assert_eq!(packet["th"][light_id]["dark"], false);
            assert_eq!(packet["th"][light_id]["c"]["BgApp"], light_bg);
        }
    }

    #[test]
    fn remote_projects_only_the_worn_skin_palette_and_roundness() {
        let ctx = eframe::egui::Context::default();
        theme::apply(&ctx, false);
        let mut draft = theme::templates().studio.data().clone();
        draft["id"] = json!("private-synthetic-id");
        draft["name"] = json!("Private synthetic name");
        draft["colors"]["BgApp"] = json!("#191919");
        draft["radius"]["steps"] = json!({"card":13,"field":7});
        let draft = ndms_mcp::theme_template(draft).unwrap();
        let skin =
            theme::SkinPreview::apply(&ctx, ndms_mcp::AppearanceLook::New, &draft, true).unwrap();
        let style = ctx.style();
        let radii = [
            style.visuals.window_corner_radius.nw,
            style.visuals.widgets.inactive.corner_radius.nw,
        ];
        let packet = theme_packet(&Appearance::new(false, Some(radii)));
        assert_eq!(packet["on"], "ndms-skin");
        assert_eq!(packet["dark"], "ndms-studio");
        assert_eq!(packet["light"], "ndms-studio-light");
        assert_eq!(packet["th"]["ndms-skin"]["c"]["BgApp"], "#191919");
        assert_eq!(packet["th"]["ndms-skin"]["r"]["card"], 13);
        assert_eq!(packet["th"]["ndms-skin"]["r"]["field"], 7);
        assert_eq!(packet["th"]["ndms-studio"]["c"]["BgApp"], "#141619");
        assert!(packet["th"]["private-synthetic-id"].is_null());
        assert!(!packet.to_string().contains("Private synthetic name"));
        drop(skin);
        let restored = theme_packet(&Appearance::new(false, None));
        assert_eq!(restored["on"], "ndms-studio");
        assert!(restored["th"]["ndms-skin"].is_null());
    }
}
