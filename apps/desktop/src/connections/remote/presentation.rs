// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Wire shapes follow RemoteHub.State.cs at Nota ea4778c2.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
    time::{Duration, Instant},
};

use eframe::egui::Color32;
use ndms_effects::ParameterInfo;
use ndms_remote::{
    ClipContent, ClipPreview, ControlBinding, ControlDevice, ControlKnob, ControlPage,
    DisplayDevice, DisplayProfile, DisplayReadback, RemoteHub, TrackControls, percent, value_text,
};
use ndms_session::{DeviceId, DeviceKind, ProjectSession, SessionTakeKind, Stamp, TrackId};
use serde_json::{Value, json};

use crate::{
    Workspace, custom_devices,
    devices_editor::device_label,
    devices_editor::filter_graph::{SPECTRUM_SAMPLES, spectrum_bands},
    midi_monitor::EditedPages,
    playback::{DeviceMeters, Playback},
    record::RemoteSlotTake,
    settings::{SessionGridOrientation, Settings},
    song::{Assets, track_palette_index},
    studio::SessionSelection,
    theme,
};

use super::{LoadedPlugin, RemoteSessionPresentation, plugin::short};

const RECORD_PREVIEW_INTERVAL: Duration = Duration::from_millis(250);

type ClipGrid = BTreeMap<(TrackId, usize), ClipPreview>;
type RecordingSlot = (TrackId, usize, bool);

#[derive(Default)]
pub(super) struct Presentation {
    controls: Option<Stamp>,
    packets: Option<(Stamp, Appearance, SceneStatus)>,
    clips: Option<((Stamp, u64), ClipGrid)>,
    live_clip: Option<(RecordingSlot, Instant)>,
    spectra: BTreeMap<DeviceId, Spectrum>,
    plugin: Option<LoadedPlugin>,
    pages: EditedPages,
}

/// One instrument's output on a phone display. It rises at once and falls slowly.
struct Spectrum {
    bands: [f32; 64],
    at: Duration,
}

impl Spectrum {
    const FLOOR: f32 = -120.0;

    fn new(at: Duration) -> Self {
        Self {
            bands: [Self::FLOOR; 64],
            at,
        }
    }

    /// `samples` is empty while no engine is running.
    fn update(&mut self, at: Duration, rate: f64, samples: &[f32]) -> [i8; 64] {
        // Nota steps this once per 33 ms display tick.
        let ticks = at.saturating_sub(self.at).as_secs_f32() / 0.033;
        self.at = at;
        let (heard, fall) = if samples.len() < SPECTRUM_SAMPLES {
            ([Self::FLOOR; 64], 3.0)
        } else {
            let bands = spectrum_bands(rate, samples, |x| 20.0 * 1000_f64.powf(x));
            (bands.unwrap_or([Self::FLOOR; 64]), 2.5)
        };
        for (band, heard) in self.bands.iter_mut().zip(heard) {
            *band = heard.max(*band - fall * ticks);
        }
        self.bands.map(|db| db.round() as i8)
    }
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

const RADIUS_STEPS: [(&str, f64); 7] = [
    ("card", 9.0),
    ("group", 7.0),
    ("field", 6.0),
    ("cell", 5.0),
    ("valueBar", 4.0),
    ("switch", 3.0),
    ("fine", 2.0),
];

#[derive(PartialEq)]
struct UserTheme {
    colors: [Option<Color32>; THEME_COLORS.len()],
    radii: [f64; RADIUS_STEPS.len()],
    font: Option<String>,
}

impl UserTheme {
    fn from_draft(draft: &ndms_mcp::ThemeDraft, accent: (theme::Accent, [u8; 3])) -> Self {
        let data = draft.data();
        let scale = data["radius"]["scale"].as_f64().unwrap_or(1.0);
        let worn = theme::worn_accent(&data["colors"], accent);
        Self {
            colors: THEME_COLORS.map(|(token, ..)| {
                if let Some(color) = accent_token(worn, token) {
                    return Some(color);
                }
                let digits = data["colors"][token].as_str()?.strip_prefix('#')?;
                let value = u32::from_str_radix(digits, 16).ok()?;
                let alpha = if digits.len() == 8 {
                    (value >> 24) as u8
                } else {
                    255
                };
                Some(Color32::from_rgba_unmultiplied(
                    (value >> 16) as u8,
                    (value >> 8) as u8,
                    value as u8,
                    alpha,
                ))
            }),
            radii: RADIUS_STEPS.map(|(key, base)| {
                data["radius"]["steps"][key]
                    .as_f64()
                    .unwrap_or_else(|| (base * scale).round())
            }),
            font: data["font"]["family"].as_str().map(str::to_owned),
        }
    }
}

/// Both of the phone's picks wear the accent (Nota MainWindow.Remote.cs 116-125).
fn accent_token(worn: Option<[Color32; 2]>, token: &str) -> Option<Color32> {
    let [accent, soft] = worn?;
    match token {
        "Accent" => Some(accent),
        "AccentSoft" => Some(soft),
        _ => None,
    }
}

#[derive(PartialEq)]
struct Appearance {
    classic: bool,
    light: bool,
    dark_pick: Option<theme::Palette>,
    light_pick: Option<theme::Palette>,
    user: [Option<UserTheme>; 2],
    accent: (theme::Accent, [u8; 3]),
    skin: Option<([Color32; THEME_COLORS.len()], [u8; 2])>,
    track_colors: [Color32; theme::track_palette::SIZE + 2],
}

impl Appearance {
    fn new(classic: bool, skin_radii: Option<[u8; 2]>) -> Self {
        Self {
            classic,
            light: false,
            dark_pick: None,
            light_pick: None,
            user: [None, None],
            accent: (theme::Accent::Orange, [0; 3]),
            skin: skin_radii.map(|radii| {
                (
                    THEME_COLORS.map(|(_, stock, _)| theme::worn_surface(stock, classic)),
                    radii,
                )
            }),
            track_colors: std::array::from_fn(theme::track_color),
        }
    }

    fn from_settings(settings: &Settings, ctx: &eframe::egui::Context) -> Self {
        let prefs = settings.preview();
        let preview = settings.mcp_preview_id().map(|_| {
            let style = ctx.style();
            [
                style.visuals.window_corner_radius.nw,
                style.visuals.widgets.inactive.corner_radius.nw,
            ]
        });
        let mut appearance = Self::new(prefs.classic, preview);
        appearance.dark_pick = prefs.appearance.dark;
        appearance.light_pick = Some(prefs.appearance.light);
        appearance.accent = (prefs.appearance.accent, prefs.appearance.custom_accent);
        appearance.light = prefs
            .appearance
            .active(ctx.system_theme())
            .is_some_and(theme::Palette::is_light);
        appearance.user = [false, true].map(|light| {
            let draft = settings.user_theme(light)?;
            Some(UserTheme::from_draft(draft, appearance.accent))
        });
        appearance
    }
}

impl Presentation {
    pub(super) fn update(
        &mut self,
        hub: &RemoteHub,
        workspace: &Workspace,
        playback: &Playback,
        settings: &Settings,
        ctx: &eframe::egui::Context,
        RemoteSessionPresentation {
            selection,
            orientation,
            take,
            plugin,
            pages,
        }: RemoteSessionPresentation<'_>,
    ) {
        let session = &workspace.session;
        let stamp = session.stamp();
        if self.controls != Some(stamp) || self.plugin != plugin || self.pages != pages {
            let (tracks, displays) = device_controls(session, plugin.as_ref(), &pages);
            hub.set_controls_with_displays(stamp, tracks, displays);
            self.controls = Some(stamp);
            self.plugin = plugin;
            self.pages = pages;
        }
        let elapsed =
            Duration::try_from_secs_f64(ctx.input(|input| input.time)).unwrap_or_default();
        let watched = hub.watched_displays(stamp);
        let meters = (!watched.is_empty())
            .then(|| playback.device_meters(session))
            .flatten();
        let readbacks = self.display_readbacks(&watched, session, meters.as_ref(), elapsed);
        hub.set_display_readbacks(stamp, readbacks);
        let appearance = Appearance::from_settings(settings, ctx);
        let appearance_changed = self
            .packets
            .as_ref()
            .is_none_or(|(was, previous, _)| *was != stamp || *previous != appearance);
        if appearance_changed {
            let colors = workspace
                .song
                .tracks
                .iter()
                .map(|track| (track.id, css(theme::track_color(track.color))))
                .collect();
            hub.set_track_colors(stamp, colors);
            hub.set_articulation_palette(std::array::from_fn(|base| {
                css(theme::track_color(base * theme::track_palette::SHADES))
            }));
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

    fn display_readbacks(
        &mut self,
        watched: &BTreeSet<(TrackId, DeviceId, DisplayDevice)>,
        session: &ProjectSession,
        meters: Option<&DeviceMeters>,
        elapsed: Duration,
    ) -> BTreeMap<DeviceId, DisplayReadback> {
        self.spectra
            .retain(|id, _| watched.iter().any(|(_, device, _)| device == id));
        watched
            .iter()
            .filter_map(|&(track, device, display)| {
                let slot = |kind| {
                    (0..32).find(|&index| session.device_id(track, kind, index) == Some(device))
                };
                let reading = match display {
                    // Nota animates the preview from UI time, including when audio is idle.
                    DisplayDevice::Audio("forge") => DisplayReadback::ForgeElapsed(elapsed),
                    DisplayDevice::Audio("compressor") => {
                        let (_, observer) =
                            meters?.effect(session, track, slot(DeviceKind::Audio)?)?;
                        let reduction = observer.gain_reduction_db();
                        if reduction <= 0.0 || !reduction.is_finite() {
                            return None;
                        }
                        DisplayReadback::GainReduction(reduction.round() as u8)
                    }
                    DisplayDevice::Audio("reverb") => {
                        let (_, observer) =
                            meters?.effect(session, track, slot(DeviceKind::Audio)?)?;
                        const WET_END: usize = 11 + 2 * 1536;
                        let mut scope = [0.0; WET_END];
                        let count = observer.read_scope(&mut scope);
                        DisplayReadback::ReverbTail(measured_tail(&scope[..count])?)
                    }
                    DisplayDevice::Midi(_) => {
                        let observer =
                            meters?.midi_effect(session, track, slot(DeviceKind::Midi)?)?;
                        let midi = |pitch| u8::try_from(pitch).ok().filter(|pitch| *pitch <= 127);
                        let (input, output) = (midi(observer.last_in()), midi(observer.last_out()));
                        if input.is_none() && output.is_none() {
                            return None;
                        }
                        DisplayReadback::MidiNotes { input, output }
                    }
                    DisplayDevice::Instrument(_) => {
                        let mut audio = [0.0; SPECTRUM_SAMPLES];
                        // The empty scope leaves the desktop card's peak holds alone.
                        let (_, rate, samples) = meters
                            .and_then(|meters| meters.read(session, track, &mut [], &mut audio))
                            .unwrap_or_default();
                        let spectrum = self
                            .spectra
                            .entry(device)
                            .or_insert_with(|| Spectrum::new(elapsed));
                        DisplayReadback::Spectrum(spectrum.update(elapsed, rate, samples))
                    }
                    _ => return None,
                };
                Some((device, reading))
            })
            .collect()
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
    let (card, field) = theme::corner_radii(classic);
    let [dark, light] = [false, true].map(|light| {
        let (built_in, name) = match (classic, light) {
            (false, false) => ("ndms-studio", "NDMS Studio"),
            (true, false) => ("ndms-classic", "NDMS Classic"),
            (false, true) => ("ndms-studio-light", "NDMS Studio Light"),
            (true, true) => ("ndms-classic-light", "NDMS Classic Light"),
        };
        let fallback = THEME_COLORS.map(|(_, stock, variants)| {
            if light {
                variants[usize::from(classic)].to_owned()
            } else {
                css(theme::surface(stock, classic))
            }
        });
        let pick = if light {
            appearance.light_pick
        } else {
            appearance.dark_pick
        };
        let worn = theme::worn_accent(theme::theme_colors(pick, classic), appearance.accent);
        let colors = std::array::from_fn(|index| {
            let token = THEME_COLORS[index].0;
            if let Some(color) = accent_token(worn, token) {
                return css(color);
            }
            let alternate = pick.and_then(|pick| pick.data(classic)["colors"][token].as_str());
            alternate.unwrap_or(&fallback[index]).to_owned()
        });
        let entry = theme_entry(name, !light, classic, colors, [card, field]);
        if let Some(user) = &appearance.user[usize::from(light)] {
            let id = if light {
                "ndms-skin-light"
            } else {
                "ndms-skin-dark"
            };
            let mut entry = entry;
            entry["name"] = json!("NDMS skin");
            for ((token, ..), color) in THEME_COLORS.iter().zip(user.colors) {
                if let Some(color) = color {
                    entry["c"][token] = json!(css(color));
                }
            }
            entry["r"] = json!(
                RADIUS_STEPS
                    .iter()
                    .zip(user.radii)
                    .map(|((key, _), value)| (*key, value))
                    .collect::<BTreeMap<_, _>>()
            );
            if let Some(font) = &user.font {
                entry["font"] = json!(font);
            }
            themes[id] = entry;
            id
        } else {
            themes[built_in] = entry;
            built_in
        }
    });
    let active = if let Some((colors, radii)) = appearance.skin {
        themes["ndms-skin"] = theme_entry("NDMS skin", true, classic, colors.map(css), radii);
        "ndms-skin"
    } else if appearance.light {
        light
    } else {
        dark
    };
    json!({"t":"theme","on":active,"dark":dark,"light":light,
        "ink":["#17181A","#FFFFFF"], "th":themes})
}

fn scene_packet(session: &ProjectSession, status: &SceneStatus) -> Value {
    let tracks = array(&session.document().manifest()["tracks"]);
    let count = session.session_scene_count().unwrap_or_default();
    let mut rows = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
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
    let count = session.session_scene_count().unwrap_or_default();
    let mut grid = BTreeMap::new();
    for (index, track) in tracks.iter().enumerate() {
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
            let color = slot["color"].as_u64().map_or_else(
                || track_palette_index(tracks, index),
                |color| color as usize,
            );
            let color = theme::track_color(color);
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
    if plan.scene >= session.session_scene_count().ok()? {
        return None;
    }
    let tracks = array(&session.document().manifest()["tracks"]);
    let track = &tracks[index];
    let color = theme::track_color(track_palette_index(tracks, index));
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
                    let start = relative_beat(note.start);
                    let end = relative_beat(note.end.unwrap_or(frame));
                    let lap = plan
                        .overdub_length()
                        .map_or(0.0, |length| (start / length).floor() * length);
                    (note.pitch, start - lap, end - lap)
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
) -> ControlKnob {
    let normalized = ((value - min) / (max - min)).clamp(0.0, 1.0);
    ControlKnob {
        text: value_text(&name, [min, max], normalized),
        name,
        normalized,
        units: Some([min, max]),
        automated: false,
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

fn authored_controls(
    kind: DisplayDevice,
    knobs: Vec<ControlKnob>,
) -> (Vec<ControlPage>, DisplayProfile) {
    static PAGES: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("device_pages.json")).expect("bundled controller pages")
    });
    let key = match kind {
        DisplayDevice::Audio(slug) => format!(
            "builtin:fx:{}",
            match slug {
                "eq" => "eq-8",
                "dynamic-eq" => "dynamic-eq-8",
                "eq3" => "eq-3",
                "amp" => "valve",
                "auto-pan" => "orbit",
                "auto-gain" => "level",
                _ => slug,
            }
        ),
        DisplayDevice::Color { .. } => "builtin:fx:color".into(),
        DisplayDevice::Instrument(slug) => format!("builtin:inst:{slug}"),
        DisplayDevice::Midi(slug) => format!(
            "builtin:midi:{}",
            match slug {
                "arpeggiator" => "arp",
                "note-length" => "length",
                _ => slug,
            }
        ),
    };
    let authored = array(&PAGES["types"][key]);
    let mut used = vec![false; knobs.len()];
    let mut result: Vec<_> = authored
        .iter()
        .map(|page| ControlPage {
            name: page["name"].as_str().unwrap_or_default().into(),
            knobs: array(&page["params"])
                .iter()
                .take(8)
                .filter_map(|name| {
                    let name = name.as_str()?;
                    let index = knobs
                        .iter()
                        .position(|knob| knob.name.eq_ignore_ascii_case(name))?;
                    used[index] = true;
                    Some(knobs[index].clone())
                })
                .collect(),
        })
        .collect();
    let profile = DisplayProfile {
        kind,
        pictures: (0..result.len()).map(Some).collect(),
        unpaged: vec![],
    };
    let remaining = knobs
        .into_iter()
        .zip(used)
        .filter_map(|(knob, used)| (!used).then_some(knob))
        .collect();
    result.extend(pages(remaining));
    (result, profile)
}

/// Lay a device out on the pages that the musician arranged for its type, which come before the
/// bundled ones (Nota DevicePageCatalog.cs 160-169).
fn arrange(
    session: &ProjectSession,
    device: &mut ControlDevice,
    profile: Option<&mut DisplayProfile>,
    edited: &EditedPages,
) {
    let index = |knob: &ControlKnob| match knob.binding {
        ControlBinding::DeviceParameter { parameter, .. } => Some(parameter),
        ControlBinding::HostedParameter { parameter, .. } => Some(parameter as usize),
        ControlBinding::RackMacro { index, .. } => Some(index),
        ControlBinding::CustomParameter { .. } => None,
    };
    let knobs = device.pages.iter().flat_map(|page| &page.knobs);
    let knobs: Vec<_> = knobs.cloned().collect();
    let params: Vec<_> = (knobs.iter())
        .filter_map(|knob| Some((index(knob)?, knob.name.clone())))
        .collect();
    // A plug-in tells its parameters only while it is loaded.
    if params.is_empty() {
        return;
    }
    let Some(pages) = edited.of(session, device.device, &params) else {
        return;
    };
    let mut used = BTreeSet::new();
    let bundled = std::mem::take(&mut device.pages);
    let slot = |parameter: Option<usize>| {
        let found = knobs.iter().find(|knob| index(knob) == parameter);
        let knob = found.filter(|_| parameter.is_some());
        knob.cloned()
            .unwrap_or_else(|| ControlKnob::empty(device.device))
    };
    device.pages = (pages.into_iter().enumerate())
        .map(|(page, (name, slots))| {
            used.extend(slots.iter().flatten().copied());
            ControlPage {
                name: name
                    .filter(|name| !name.is_empty())
                    .map_or_else(|| (page + 1).to_string(), |name| short(&name)),
                knobs: slots.into_iter().take(8).map(slot).collect(),
            }
        })
        .collect();
    let Some(profile) = profile else {
        return;
    };
    // A page keeps the picture of its name, else of its place (Nota DeviceDisplays.cs 37-43).
    let drawn = profile.pictures.len();
    let picture = |(place, page): (usize, &ControlPage)| {
        let mut named = bundled[..drawn].iter();
        named
            .position(|known| known.name.eq_ignore_ascii_case(&page.name))
            .or((place < drawn).then_some(place))
    };
    profile.pictures = device.pages.iter().enumerate().map(picture).collect();
    profile.unpaged = (knobs.into_iter())
        .filter(|knob| index(knob).is_none_or(|index| !used.contains(&index)))
        .collect();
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
                short(&name)
            },
            normalized: f64::from(value),
            text: percent(value.into()),
            units: None,
            automated: false,
            binding: ControlBinding::RackMacro { device: id, index },
        })
        .collect();
    Some(ControlDevice {
        device: id,
        name,
        pages: vec![ControlPage {
            name: "Macros".into(),
            knobs,
        }],
    })
}

fn measured_tail(scope: &[f32]) -> Option<[Option<u8>; 64]> {
    // Reverb scope history follows the desktop graph: 11 header values, 1536 input and wet levels.
    let input = scope.get(11..11 + 1536)?;
    let wet = scope.get(11 + 1536..11 + 2 * 1536)?;
    let onset = (3..input.len())
        .rev()
        .find(|&i| input[i] > -50.0 && input[i] - input[i - 3] > 9.0 && input[i] >= input[i - 1])?;
    let reference = input[onset];
    Some(std::array::from_fn(|index| {
        let start = onset + index * 24;
        let bucket = wet.get(start..wet.len().min(start + 24))?;
        let peak = bucket
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .reduce(f32::max)?;
        Some(
            ((peak - reference + 72.0) / 72.0 * 37.0)
                .clamp(0.0, 37.0)
                .round() as u8,
        )
    }))
}

/// A device without a built-in page layout: a plug-in, Custom DSP or External MIDI. It
/// keeps its place in the chain even when it has nothing to turn.
fn other_device(
    session: &ProjectSession,
    track: TrackId,
    (id, stage, slot): (DeviceId, DeviceKind, usize),
    value: &Value,
    plugin: Option<&LoadedPlugin>,
) -> ControlDevice {
    let loaded = plugin.filter(|plugin| plugin.device == id);
    let knobs = if let Some(plugin) = loaded {
        plugin.knobs()
    } else {
        let device = custom_devices::Device { track, id, stage };
        let custom = custom_devices::kind(stage, value)
            .and_then(|_| custom_devices::Review::controller_parameters(session, device));
        let controls = custom.iter().flat_map(|controls| &controls.parameters);
        controls
            .map(|control| ControlKnob {
                name: short(&control.name),
                normalized: control.current,
                text: percent(control.current),
                units: None,
                automated: false,
                binding: ControlBinding::CustomParameter {
                    device: id,
                    parameter: control.id,
                },
            })
            .collect()
    };
    let mut pages = pages(knobs);
    if pages.is_empty() {
        // Only the approved editor on the computer can say what a plug-in's knobs are.
        let closed = loaded.is_none() && value["pluginId"].is_string();
        pages.push(ControlPage {
            name: if closed { "Load on computer" } else { "Page 1" }.into(),
            knobs: vec![],
        });
    }
    ControlDevice {
        device: id,
        name: short(&device_label(id, stage, slot, value)),
        pages,
    }
}

fn device_controls(
    session: &ProjectSession,
    plugin: Option<&LoadedPlugin>,
    edited: &EditedPages,
) -> (Vec<TrackControls>, BTreeMap<DeviceId, DisplayProfile>) {
    let mut displays = BTreeMap::new();
    let tracks = array(&session.document().manifest()["tracks"])
        .iter()
        .enumerate()
        .filter_map(|(track_index, row)| {
            let track = session.track_id(track_index)?;
            let mut devices = Vec::new();
            let mut xy = None;
            for (index, effect) in array(&row["midiEffects"]).iter().enumerate() {
                let Some(id) = session.device_id(track, DeviceKind::Midi, index) else {
                    continue;
                };
                let place = (id, DeviceKind::Midi, index);
                let kind = effect["kind"].as_u64();
                if kind == Some(6)
                    && let Some(device) = rack(session, id, "MIDI Effect Rack".into())
                {
                    devices.push(device);
                    continue;
                }
                let Some((kind, values)) = kind
                    .and_then(|kind| ndms_midi_effects::MidiEffectKind::ALL.get(kind as usize))
                    .copied()
                    .zip(ndms_midi_effects::parameter_values(effect).ok())
                else {
                    devices.push(other_device(session, track, place, effect, plugin));
                    continue;
                };
                let knobs = values
                    .into_iter()
                    .enumerate()
                    .filter_map(|(parameter, value)| {
                        let info = kind.param(parameter)?;
                        if info.min >= info.max || matches!(info.name.as_ref(), "View" | "Learn") {
                            return None;
                        }
                        Some(knob(
                            id,
                            parameter,
                            info.name.into_owned(),
                            f64::from(value),
                            f64::from(info.min),
                            f64::from(info.max),
                        ))
                    })
                    .collect();
                let (pages, profile) = authored_controls(DisplayDevice::Midi(kind.slug()), knobs);
                displays.insert(id, profile);
                let name = effect["name"]
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or(kind.slug());
                devices.push(ControlDevice {
                    device: id,
                    name: short(name),
                    pages,
                });
            }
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
                            let value = f64::from(value);
                            // Nota prints an instrument's parameters in percent, whatever the name.
                            ControlKnob {
                                text: percent(value.clamp(0.0, 1.0)),
                                units: None,
                                ..knob(id, index, parameter.id.into(), value, 0.0, 1.0)
                            }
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
                    let (pages, profile) =
                        authored_controls(DisplayDevice::Instrument(registration.slug), knobs);
                    displays.insert(id, profile);
                    devices.push(ControlDevice {
                        device: id,
                        name: registration.slug.into(),
                        pages,
                    });
                } else if instrument["pluginId"].is_string()
                    || instrument["kind"].as_i64().is_some_and(|kind| kind != -2)
                {
                    let place = (id, DeviceKind::Instrument, 0);
                    devices.push(other_device(session, track, place, instrument, plugin));
                }
            }
            for (index, effect) in array(&row["devices"]).iter().enumerate() {
                let Some(id) = session.device_id(track, DeviceKind::Audio, index) else {
                    continue;
                };
                let place = (id, DeviceKind::Audio, index);
                let kind = effect["builtinKind"]
                    .as_u64()
                    .and_then(|kind| u32::try_from(kind).ok());
                if kind == Some(5)
                    && let Some(device) = rack(session, id, "Effect Rack".into())
                {
                    devices.push(device);
                    continue;
                }
                let Some((kind, metadata)) =
                    kind.and_then(|kind| Some((kind, ndms_effects::builtin_parameters(kind)?)))
                else {
                    devices.push(other_device(session, track, place, effect, plugin));
                    continue;
                };
                let name = effect["name"]
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .or_else(|| ndms_effects::builtin_id(kind))
                    .unwrap_or("Effect");
                let name = short(name);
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
                        )
                    })
                    .collect();
                if knobs.is_empty() {
                    devices.push(other_device(session, track, place, effect, plugin));
                    continue;
                }
                if kind == 7 && xy.is_none() {
                    let x = knobs.iter().find(|knob| knob.name == "Freq").cloned();
                    let y = knobs.iter().find(|knob| knob.name == "Res").cloned();
                    if let (Some(x), Some(y)) = (x, y) {
                        xy = Some((name.clone(), [x, y]));
                    }
                }
                let pages = if let Some(slug) = ndms_effects::builtin_id(kind) {
                    let display = if slug == "color" {
                        let pre_enabled = metadata
                            .iter()
                            .enumerate()
                            .find(|(_, info)| info.name == "Pre enabled")
                            .is_some_and(|(parameter, info)| {
                                effect["params"][parameter]
                                    .as_f64()
                                    .unwrap_or(f64::from(info.default))
                                    >= 0.5
                            });
                        DisplayDevice::Color { pre_enabled }
                    } else {
                        DisplayDevice::Audio(slug)
                    };
                    let (pages, profile) = authored_controls(display, knobs);
                    displays.insert(id, profile);
                    pages
                } else {
                    pages(knobs)
                };
                devices.push(ControlDevice {
                    device: id,
                    name,
                    pages,
                });
            }
            for device in &mut devices {
                arrange(session, device, displays.get_mut(&device.device), edited);
            }
            Some(TrackControls { track, devices, xy })
        })
        .collect();
    (tracks, displays)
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
    fn f0808_macros_lists_every_device_of_a_long_chain() {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0,
                    "midiEffects":vec![json!({"kind":0}); 33],
                    "devices":vec![json!({"builtinKind":7,"params":[0.5,0.5]}); 40]}]}))
                .unwrap(),
        );
        let (tracks, _) = device_controls(&session, None, &EditedPages::default());
        assert_eq!(tracks[0].devices.len(), 73);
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
        let (grids, displays) = device_controls(&session, None, &EditedPages::default());
        assert_eq!(
            displays.get(&id).map(|profile| profile.kind),
            Some(DisplayDevice::Audio("auto-filter"))
        );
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
        let (controls, _) = device_controls(&session, None, &EditedPages::default());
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

    fn f0808_audio(kind: u32, edits: &[(&str, f64)]) -> ProjectSession {
        let params: Vec<_> = ndms_effects::builtin_parameters(kind)
            .unwrap()
            .iter()
            .map(|info| {
                edits
                    .iter()
                    .find(|(name, _)| *name == info.name)
                    .map_or(f64::from(info.default), |entry| entry.1)
            })
            .collect();
        ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion": 39, "tracks": [
                    {"type": 1, "devices": [{"builtinKind": kind, "params": params}]}
                ]}))
                .unwrap(),
        )
    }

    fn f0808_display(session: &ProjectSession, page: usize) -> Vec<u8> {
        f0808_display_with(session, page, BTreeMap::new())
    }

    fn f0808_display_with(
        session: &ProjectSession,
        page: usize,
        readbacks: BTreeMap<DeviceId, DisplayReadback>,
    ) -> Vec<u8> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let hub = RemoteHub::new();
        let track = session.track_id(0).unwrap();
        let (tracks, displays) = device_controls(session, None, &EditedPages::default());
        hub.set_controls_with_displays(session.stamp(), tracks, displays);
        hub.set_display_readbacks(session.stamp(), readbacks);
        let packet = hub.render_display(track, 0, page).unwrap();
        assert_eq!(packet["pg"], page);
        assert_eq!(packet["enc"], "rle4");
        let image: Vec<_> = STANDARD
            .decode(packet["f"].as_str().unwrap())
            .unwrap()
            .into_iter()
            .flat_map(|run| std::iter::repeat_n(run & 15, usize::from(run >> 4) + 1))
            .collect();
        assert_eq!(image.len(), 128 * 48);
        image
    }

    #[test]
    fn f0808_authored_instrument_controls_bind_to_registered_ids() {
        let authored: Value = serde_json::from_str(include_str!("device_pages.json")).unwrap();
        let mut mismatches = Vec::new();
        for registration in ndms_instruments::REGISTRATIONS {
            let expected = array(&authored["types"][format!("builtin:inst:{}", registration.slug)]);
            if expected.is_empty() {
                continue;
            }
            let session = ProjectSession::new(
                ProjectDocument::new()
                    .with_manifest(json!({"formatVersion": 39, "tracks": [{
                        "type": 1, "instrument": {"kind": registration.kind}
                    }]}))
                    .unwrap(),
            );
            let (tracks, _) = device_controls(&session, None, &EditedPages::default());
            let pages = &tracks[0].devices[0].pages;
            for (i, source) in expected.iter().enumerate() {
                let ids: Vec<_> = array(&source["params"])
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                let page = &pages[i];
                let actual: Vec<_> = page.knobs.iter().map(|knob| knob.name.as_str()).collect();
                if actual != ids {
                    mismatches.push((
                        registration.slug,
                        page.name.clone(),
                        ids.into_iter()
                            .filter(|id| !actual.contains(id))
                            .map(str::to_owned)
                            .collect::<Vec<_>>(),
                    ));
                }
            }
        }
        assert!(mismatches.is_empty(), "{mismatches:?}");
    }

    #[test]
    fn f0808_authored_forge_and_color_pages_use_real_knobs_and_config() {
        let forge = f0808_audio(
            17,
            &[("S1 Drive", 1.0), ("S2 Drive", 0.8), ("S3 Drive", 0.6)],
        );
        let (tracks, _) = device_controls(&forge, None, &EditedPages::default());
        let stages = &tracks[0].devices[0].pages[1];
        assert_eq!(stages.name, "Stages");
        assert_eq!(
            stages
                .knobs
                .iter()
                .map(|knob| knob.name.as_str())
                .collect::<Vec<_>>(),
            [
                "S1 Drive", "S2 Drive", "S3 Drive", "S1 Out", "S2 Out", "S3 Out", "Env Tone"
            ]
        );
        assert_eq!(f0808_display(&forge, 1)[10 * 128 + 2], 10);

        let centered = f0808_audio(27, &[("Pre", 0.5), ("Post", 0.5)]);
        let disabled = f0808_audio(27, &[("Pre", 1.0), ("Post", 0.5), ("Pre enabled", 0.0)]);
        let enabled = f0808_audio(27, &[("Pre", 1.0), ("Post", 0.5), ("Pre enabled", 1.0)]);
        let post = f0808_audio(27, &[("Pre", 0.5), ("Post", 1.0), ("Pre enabled", 0.0)]);
        let (tracks, _) = device_controls(&enabled, None, &EditedPages::default());
        let pages = &tracks[0].devices[0].pages;
        assert_eq!(pages[1].name, "Spectral");
        assert_eq!(pages[1].knobs[0].name, "Pre");
        assert!(
            pages
                .iter()
                .flat_map(|page| &page.knobs)
                .all(|knob| knob.name != "Pre enabled")
        );
        let unshifted = f0808_display(&disabled, 1);
        assert_eq!(unshifted, f0808_display(&centered, 1));
        let shifted = f0808_display(&enabled, 1);
        assert_ne!(unshifted, shifted);
        assert_eq!(shifted, f0808_display(&post, 1));
        assert_eq!(f0808_display(&enabled, 0), f0808_display(&disabled, 0));
    }

    #[test]
    fn f0808_forge_main_curve_tracks_lfo_rate_depth_and_phase() {
        let render = |amount, depth, rate, millis, page| {
            let session = f0808_audio(
                17,
                &[("Amount", amount), ("LFO Drive", depth), ("LFO Rate", rate)],
            );
            let hub = RemoteHub::new();
            let track = session.track_id(0).unwrap();
            let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
            let stamp = session.stamp();
            let (tracks, displays) = device_controls(&session, None, &EditedPages::default());
            hub.set_controls_with_displays(stamp, tracks, displays);
            hub.set_display_readbacks(
                stamp,
                BTreeMap::from([(
                    device,
                    DisplayReadback::ForgeElapsed(Duration::from_millis(millis)),
                )]),
            );
            hub.render_display(track, 0, page).unwrap()["f"].clone()
        };
        let unmodulated = render(0.1, 0.0, 0.5, 250, 0);
        let positive = render(0.1, 1.0, 0.5, 250, 0);
        let negative = render(0.1, 1.0, 0.5, 750, 0);
        assert_ne!(positive, unmodulated);
        assert_ne!(negative, render(0.1, 0.0, 0.5, 750, 0));
        assert_eq!(positive, render(0.2, 0.0, 0.5, 250, 0));
        assert_eq!(negative, render(0.0, 0.0, 0.5, 750, 0));
        assert_eq!(unmodulated, render(0.1, 1.0, 1.0, 250, 0));
        assert_eq!(render(0.1, 1.0, 0.5, 0, 0), render(0.1, 0.0, 0.5, 0, 0));
        assert_ne!(unmodulated, render(0.1, 0.0, 0.5, 0, 0));
        assert_eq!(render(0.1, 1.0, 0.5, 0, 1), render(0.1, 1.0, 0.5, 250, 1));
    }

    fn f0808_set_instrument(session: &mut ProjectSession, instrument: i32, name: &str, value: f64) {
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let index = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|reg| reg.kind == instrument)
            .unwrap()
            .parameters
            .iter()
            .position(|parameter| parameter.id == name)
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[ndms_session::Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                }],
            )
            .unwrap();
    }

    fn f0808_columns(dots: &[u8], x0: usize, x1: usize) -> Vec<u8> {
        dots.chunks_exact(128)
            .skip(9)
            .flat_map(|row| &row[x0..x1])
            .copied()
            .collect()
    }

    #[test]
    fn f0808_chain_lists_plug_ins_custom_dsp_and_external_midi_in_order() {
        use crate::connections::LoadedParameter;
        use ndms_session::Command;
        let plugin = |name: &str| {
            json!({"builtinKind": -1, "pluginId": "vst3:00112233445566778899AABBCCDDEEFF",
                "pluginName": name, "bypassed": true, "params": []})
        };
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion": 39, "tracks": [
                    {"type": 1, "midiEffects": [{"kind": 0}], "instrument": {"kind": 19},
                        "devices": [plugin("Open EQ"), {"builtinKind": 7}, plugin("Closed Delay")]},
                    {"type": 1, "instrument": {"kind": -2}}
                ]}))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let custom = Command::InsertCustomDevice {
            track: Some(track),
            kind: DeviceKind::Audio,
            index: 1,
            source: "export default device({params:{gain:number(0.5,0,1)},\
                process(l,r){return [l*gain,r*gain];}});"
                .into(),
            samples: vec![],
        };
        session.apply(session.stamp(), &[custom]).unwrap();
        let audio = |slot| session.device_id(track, DeviceKind::Audio, slot).unwrap();
        let loaded = LoadedPlugin {
            device: audio(0),
            parameters: (0..9)
                .map(|id| LoadedParameter {
                    id: 40 + id,
                    name: format!("Band {id}"),
                    reading: (id == 0).then(|| (0.25, Some("-6 dB".into()))),
                })
                .collect(),
        };
        let (tracks, displays) = device_controls(&session, Some(&loaded), &EditedPages::default());
        assert!(tracks[1].devices.is_empty());
        let chain = &tracks[0].devices;
        let shown: Vec<_> = chain
            .iter()
            .map(|device| {
                let pages: Vec<_> = device
                    .pages
                    .iter()
                    .map(|page| (page.name.as_str(), page.knobs.len()))
                    .collect();
                (device.name.as_str(), pages)
            })
            .collect();
        assert_eq!(
            shown[1..=3],
            [
                ("External MIDI", vec![("Page 1", 0)]),
                ("Open EQ", vec![("Page 1", 8), ("Page 2", 1)]),
                ("Custom Audio Effect", vec![("Page 1", 1)]),
            ]
        );
        assert_eq!(shown[4].0, "auto-filter");
        assert_eq!(shown[5], ("Closed Delay", vec![("Load on computer", 0)]));
        assert_eq!(chain.len(), 6);
        for (slot, device) in chain[2..].iter().enumerate() {
            assert_eq!(device.device, audio(slot));
        }
        assert!(!displays.contains_key(&audio(0)));

        let [first, second, ..] = chain[2].pages[0].knobs.as_slice() else {
            panic!("no plug-in knobs")
        };
        assert_eq!((first.normalized, first.text.as_str()), (0.25, "-6 dB"));
        assert!(second.normalized.is_nan(), "an unread value is no zero");
        assert_eq!(first.binding.command(0.5), None);
        let gain = &chain[3].pages[0].knobs[0];
        assert_eq!((gain.name.as_str(), gain.normalized), ("gain", 0.5));
        let turned = gain.binding.command(0.75).unwrap();
        session.apply(session.stamp(), &[turned]).unwrap();
        let (tracks, _) = device_controls(&session, None, &EditedPages::default());
        assert_eq!(tracks[0].devices[3].pages[0].knobs[0].normalized, 0.75);
        // Losing the editor keeps the plug-in's place in the chain.
        assert_eq!(tracks[0].devices[2].pages[0].name, "Load on computer");
    }

    /// A project with one held note, and a function that plays the next 170 ms of it.
    fn f0808_playing(instrument: Value) -> (ProjectSession, DeviceMeters, impl FnMut()) {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion": 39, "tracks": [
                    {"type": 1, "instrument": instrument,
                        "midiClips": [{"startBeat": 0, "lengthBeats": 4, "active": true, "notes": [
                            {"pitch": 60, "start": 0, "length": 4, "velocity": 0.9}
                        ]}]}
                ]}))
                .unwrap(),
        );
        let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        let stamp = ndms_realtime::GraphStamp {
            generation: session.stamp().generation,
            revision: session.stamp().revision,
        };
        let meters = DeviceMeters::observe(&mut renderer, stamp)
            .unwrap()
            .unwrap();
        let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp);
        control.play();
        let play = move || {
            let _playing = &control;
            for _ in 0..64 {
                audio.process(&mut [[0.0; 2]; 128]);
            }
        };
        (session, meters, play)
    }

    #[test]
    fn f0808_instrument_filter_pages_show_the_sounding_spectrum_and_let_it_fall() {
        use DisplayDevice::Instrument;
        let tick = Duration::from_millis(33);
        // Middle C is band 23 of 64. Nota Bass sounds an octave lower.
        for (kind, slug, page, end, root) in [
            (0, "synth", 0, 75, 23),
            (6, "volt", 0, 75, 23),
            (7, "bass", 0, 75, 17),
            (5, "aurora", 3, 128, 23),
            (13, "monolith", 0, 75, 23),
        ] {
            let (session, meters, mut play) = f0808_playing(json!({"kind": kind}));
            let track = session.track_id(0).unwrap();
            let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
            let watched = BTreeSet::from([(track, device, Instrument(slug))]);
            let silent = f0808_display(&session, page);

            let mut presentation = Presentation::default();
            let mut read = |meters, at| {
                presentation.display_readbacks(&watched, &session, meters, at)[&device].clone()
            };
            assert_eq!(
                read(Some(&meters), Duration::ZERO),
                DisplayReadback::Spectrum([-120; 64])
            );
            play();
            let live = read(Some(&meters), tick);
            let DisplayReadback::Spectrum(bands) = live.clone() else {
                panic!("{slug}: {live:?}");
            };
            let peak = *bands.iter().max().unwrap();
            assert!(peak > -60 && bands[root] >= peak - 3, "{slug}: {bands:?}");
            assert!(bands[63] < peak - 30, "{slug}: {bands:?}");
            let DisplayReadback::Spectrum(falling) = read(None, tick * 3) else {
                panic!("{slug} lost its spectrum")
            };
            for (was, now) in bands.into_iter().zip(falling) {
                let expected = (f32::from(was) - 6.0).max(-120.0);
                assert!(
                    (f32::from(now) - expected).abs() <= 1.0,
                    "{slug}: {was} fell to {now}"
                );
            }

            let picture = f0808_display_with(&session, page, BTreeMap::from([(device, live)]));
            let added = |x: usize| {
                (9..48)
                    .filter(|y| silent[y * 128 + x] == 0 && picture[y * 128 + x] == 3)
                    .count()
            };
            let bars: Vec<_> = (0..end).map(added).collect();
            assert!(
                bars.iter().sum::<usize>() > 40,
                "{slug} page {page} draws no spectrum: {bars:?}"
            );
            assert!(bars.iter().skip(1).step_by(2).all(|&height| height == 0));
            assert_eq!(
                f0808_columns(&silent, end, 128),
                f0808_columns(&picture, end, 128),
                "{slug}: the envelope half keeps its picture"
            );
        }
    }

    #[test]
    fn f0808_instrument_filter_pages_follow_the_type_slope_and_drive() {
        for (kind, page, end, edits) in [
            (0, 0, 75, &[("filtype", 1.0), ("resonance", 0.9)][..]),
            (1, 0, 75, &[("filtertype", 1.0)]),
            (6, 0, 75, &[("fil1type", 1.0 / 3.0), ("fil1slope", 1.0)]),
            (7, 0, 75, &[("filtype", 1.0), ("filtype", 0.0)]),
            (5, 3, 128, &[("fil1type", 0.25), ("fxdrive", 1.0)]),
            (18, 2, 75, &[("lo.a.mmmode", 1.0 / 3.0)]),
        ] {
            let mut session = ProjectSession::new(
                ProjectDocument::new()
                    .with_manifest(json!({"formatVersion": 39, "tracks": [
                        {"type": 1, "instrument": {"kind": kind}}
                    ]}))
                    .unwrap(),
            );
            for cutoff in ["cutoff", "fil1freq", "filfreq", "lo.a.mmcut"] {
                let known = ndms_instruments::REGISTRATIONS
                    .iter()
                    .find(|item| item.kind == kind)
                    .is_some_and(|item| item.parameters.iter().any(|p| p.id == cutoff));
                if known {
                    f0808_set_instrument(&mut session, kind, cutoff, 0.5);
                }
            }
            let mut before = f0808_display(&session, page);
            for &(name, value) in edits {
                f0808_set_instrument(&mut session, kind, name, value);
                let after = f0808_display(&session, page);
                assert_ne!(
                    f0808_columns(&before, 0, end),
                    f0808_columns(&after, 0, end),
                    "{kind}: {name} leaves the filter picture alone"
                );
                assert_eq!(
                    f0808_columns(&before, end, 128),
                    f0808_columns(&after, end, 128),
                    "{kind}: {name} moves the envelope"
                );
                before = after;
            }
        }
    }

    #[test]
    fn f0808_aurora_mod_draws_the_second_envelope_and_both_lfos() {
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion": 39, "tracks": [
                    {"type": 1, "instrument": {"kind": 5}}
                ]}))
                .unwrap(),
        );
        let (tracks, _) = device_controls(&session, None, &EditedPages::default());
        assert_eq!(tracks[0].devices[0].pages[2].name, "Mod");
        let initial = f0808_display(&session, 2);
        f0808_set_instrument(&mut session, 5, "env2attack", 0.9);
        let envelope = f0808_display(&session, 2);
        assert_ne!(
            f0808_columns(&initial, 0, 61),
            f0808_columns(&envelope, 0, 61)
        );
        assert_eq!(
            f0808_columns(&initial, 66, 128),
            f0808_columns(&envelope, 66, 128)
        );
        let mut previous = envelope;
        for parameter in ["lfo1rate", "lfo2rate"] {
            f0808_set_instrument(&mut session, 5, parameter, 0.95);
            let next = f0808_display(&session, 2);
            assert_ne!(
                f0808_columns(&previous, 66, 128),
                f0808_columns(&next, 66, 128)
            );
            assert_eq!(f0808_columns(&previous, 0, 61), f0808_columns(&next, 0, 61));
            previous = next;
        }
    }

    #[test]
    fn f0808_volt_filter_page_tracks_filter_two_and_filter_envelope() {
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion": 39, "tracks": [
                    {"type": 1, "instrument": {"kind": 6}}
                ]}))
                .unwrap(),
        );
        let (tracks, _) = device_controls(&session, None, &EditedPages::default());
        let filter = &tracks[0].devices[0].pages[2];
        assert_eq!(filter.name, "Filter");
        assert_eq!(
            filter
                .knobs
                .iter()
                .map(|knob| knob.name.as_str())
                .collect::<Vec<_>>(),
            [
                "fattack",
                "fdecay",
                "fsustain",
                "frelease",
                "fil2freq",
                "fil2reso",
                "velfilter",
                "velamp"
            ]
        );
        let initial = f0808_display(&session, 2);
        f0808_set_instrument(&mut session, 6, "fil1freq", 0.1);
        assert_eq!(initial, f0808_display(&session, 2));
        f0808_set_instrument(&mut session, 6, "fil2freq", 0.15);
        let filter_two = f0808_display(&session, 2);
        assert_ne!(
            f0808_columns(&initial, 81, 128),
            f0808_columns(&filter_two, 81, 128)
        );
        assert_eq!(
            f0808_columns(&initial, 0, 75),
            f0808_columns(&filter_two, 0, 75)
        );
        f0808_set_instrument(&mut session, 6, "fattack", 0.9);
        let envelope = f0808_display(&session, 2);
        assert_ne!(
            f0808_columns(&filter_two, 0, 75),
            f0808_columns(&envelope, 0, 75)
        );
        assert_eq!(
            f0808_columns(&filter_two, 81, 128),
            f0808_columns(&envelope, 81, 128)
        );
    }

    #[test]
    fn f0808_effect_previews_use_modulation_and_engine_frequency_ranges() {
        let phaser =
            |rate, depth| f0808_display(&f0808_audio(24, &[("Rate", rate), ("Depth", depth)]), 0);
        assert_ne!(phaser(0.2, 0.6), phaser(0.8, 0.6));
        assert_ne!(phaser(0.2, 0.6), phaser(0.2, 0.0));
        let phaser = f0808_display(
            &f0808_audio(24, &[("Center", 0.5), ("Depth", 0.0), ("Stages", 0.0)]),
            0,
        );
        let trough = phaser
            .chunks_exact(128)
            .rfind(|row| row.contains(&13))
            .unwrap();
        assert!(
            trough[57..=61].contains(&13),
            "500 Hz on the log frequency axis"
        );

        let vocoder = |bands| {
            f0808_display(
                &f0808_audio(26, &[("Bands", bands), ("Low", 0.5), ("High", 0.5)]),
                1,
            )
        };
        for (setting, count) in [(0.0, 8), (1.0, 32)] {
            let image = vocoder(setting);
            let centers: Vec<_> = image[13 * 128..14 * 128]
                .iter()
                .enumerate()
                .filter_map(|(x, &dot)| (dot == 9).then_some(x))
                .collect();
            assert_eq!(centers.len(), count);
            assert!(centers.iter().all(|x| (36..=106).contains(x)));
        }

        let amp = f0808_display(&f0808_audio(6, &[("Low Cut", 0.5), ("High Cut", 0.5)]), 1);
        let chamber = f0808_display(
            &f0808_audio(20, &[("EQ Low Cut", 0.5), ("EQ High Cut", 0.5)]),
            1,
        );
        for image in [amp, chamber] {
            assert!(
                image
                    .chunks_exact(128)
                    .skip(9)
                    .take(22)
                    .any(|row| row[64] == 13)
            );
        }
    }

    #[test]
    fn f0808_equalizer_response_stays_visible_on_appended_control_pages() {
        for kind in [0, 13] {
            let on = f0808_audio(
                kind,
                &[
                    ("1 Type", 2.0),
                    ("1 Freq", 1000.0),
                    ("1 Gain", 15.0),
                    ("1 On", 1.0),
                ],
            );
            let off = f0808_audio(
                kind,
                &[
                    ("1 Type", 2.0),
                    ("1 Freq", 1000.0),
                    ("1 Gain", 15.0),
                    ("1 On", 0.0),
                ],
            );
            let (tracks, displays) = device_controls(&on, None, &EditedPages::default());
            let authored = displays.values().next().unwrap().pictures.len();
            let page = tracks[0].devices[0]
                .pages
                .iter()
                .enumerate()
                .skip(authored)
                .find(|(_, page)| page.knobs.iter().any(|knob| knob.name == "1 On"))
                .map(|(index, _)| index)
                .unwrap();
            let main = f0808_display(&on, 0);
            let remaining = f0808_display(&on, page);
            assert_eq!(&main[8 * 128..], &remaining[8 * 128..]);
            assert_ne!(&remaining[8 * 128..], &f0808_display(&off, page)[8 * 128..]);
        }
    }

    /// Nota ControlParams.cs 146-175.
    #[test]
    fn f0808_effects_print_their_own_units_and_the_rest_percent() {
        let document = |tracks: Value| {
            let manifest = json!({"formatVersion": 39, "tracks": tracks});
            ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
        };
        let session = document(json!([{
            "type": 1, "instrument": {"kind": 0}, "midiEffects": [{"kind": 2}, {"kind": 4}],
            "devices": [
                {"builtinKind": 7, "params": [0.6, 0.255]},
                {"builtinKind": 0, "params": ndms_effects::builtin_parameters(0).unwrap()
                    .iter().map(|parameter| match parameter.name {
                        "1 Freq" => 1250.0,
                        "2 Freq" => 440.4,
                        "1 Gain" => -6.25,
                        _ => f64::from(parameter.default),
                    }).collect::<Vec<_>>()},
            ]
        }]));
        let (tracks, _) = device_controls(&session, None, &EditedPages::default());
        let text = |device: usize, name: &str| {
            let pages = &tracks[0].devices[device].pages;
            let mut knobs = pages.iter().flat_map(|page| &page.knobs);
            let knob = knobs.find(|knob| knob.name == name).unwrap();
            assert_eq!(knob.text, knob.text_at(knob.normalized), "{name}");
            knob.text.clone()
        };
        // 30 Hz times 600 to the 0.6.
        assert_eq!(text(3, "Freq"), "1.4 kHz");
        assert_eq!(text(3, "Res"), "26 %");
        assert_eq!(text(4, "1 Freq"), "1.3 kHz");
        assert_eq!(text(4, "2 Freq"), "440 Hz");
        assert_eq!(text(4, "1 Gain"), "-6.3 dB");
        // A whole number of a wide range, and a value of a narrow one.
        assert_eq!(text(0, "Transpose"), "0");
        assert_eq!(text(1, "Out High"), "100 %");
        assert_eq!(text(4, "1 Q"), "0.71");
        // An instrument tells no units.
        assert!(text(2, "cutoff").ends_with(" %"));
        assert!(text(2, "gain").ends_with(" %"));
    }

    /// Nota DevicePageCatalog.cs 160-169, DeviceWalk.cs 38-53 and DeviceDisplays.cs 37-43.
    #[test]
    fn f0808_a_phone_follows_the_pages_arranged_on_the_computer() {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion": 39, "tracks": [{
                    "type": 1, "instrument": {"kind": 0},
                    "devices": [{"builtinKind": 7, "params": [0.6, 0.2]}, {"builtinKind": 1}]
                }]}))
                .unwrap(),
        );
        let edited = EditedPages::from_types(json!({
            "builtin:fx:auto-filter": [
                {"name": "Mod", "params": ["Res", null, "Freq", "Gone"]},
                {"params": ["Gain"]},
                {"name": "Third", "params": []},
            ],
            "builtin:inst:synth": [{"name": "Mine", "params": ["id:release", "id:cutoff"]}],
        }));
        let (tracks, displays) = device_controls(&session, None, &edited);
        let [synth, filter, compressor] = &tracks[0].devices[..] else {
            panic!("three devices");
        };
        let names = |page: &ControlPage| -> Vec<_> {
            page.knobs.iter().map(|knob| knob.name.clone()).collect()
        };
        assert_eq!(synth.pages.len(), 1);
        assert_eq!(names(&synth.pages[0]), ["release", "cutoff"]);
        let titles: Vec<_> = filter.pages.iter().map(|page| page.name.as_str()).collect();
        assert_eq!(titles, ["Mod", "2", "Third"]);
        // An empty slot and a parameter that is not there keep their knob.
        assert_eq!(names(&filter.pages[0]), ["Res", "", "Freq", ""]);
        assert_eq!(names(&filter.pages[1]), ["Gain"]);
        assert_eq!(compressor.pages[0].name, "Main");
        // The pictures go with the page's name, else with its place.
        let profile = &displays[&filter.device];
        assert_eq!(profile.pictures, [Some(1), Some(1), None]);
        assert!(profile.unpaged.iter().any(|knob| knob.name == "Drive"));
        assert!(profile.unpaged.iter().all(|knob| knob.name != "Freq"));
    }

    /// Nota RemoteHub.State.cs 502 leaves out only the devices of groups.
    #[test]
    fn f0808_a_return_shows_its_devices() {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion": 39, "tracks": [
                    {"type": 1, "instrument": {"kind": 0}},
                    {"type": 2, "name": "Echo", "devices": [{"builtinKind": 7, "params": [0.6, 0.2]}]}
                ]}))
                .unwrap(),
        );
        let (tracks, _) = device_controls(&session, None, &EditedPages::default());
        let echo = session.track_id(1).unwrap();
        let echo = tracks.iter().find(|track| track.track == echo).unwrap();
        assert_eq!(echo.devices[0].pages[0].knobs[0].name, "Freq");
    }

    /// Nota MainWindow.Remote.cs 109-131: the worn theme and both of the phone's picks take the
    /// accent, and a new accent sends them again. The colors are those that Nota's Accent.cs prints
    /// for these themes, as in `theme::accent`.
    #[test]
    fn f0787_the_phone_wears_the_chosen_accent() {
        use theme::{Accent, Palette};
        let look = |accent, light, user| Appearance {
            dark_pick: Some(Palette::StudioDark),
            light_pick: Some(light),
            accent,
            user,
            ..Appearance::new(false, None)
        };
        let colors = |look: &Appearance| {
            let packet = theme_packet(look);
            ["dark", "light"].map(|side| {
                let worn = &packet["th"][packet[side].as_str().unwrap()]["c"];
                ["Accent", "AccentSoft"].map(|token| worn[token].as_str().unwrap().to_owned())
            })
        };
        let own = look((Accent::Orange, [0; 3]), Palette::EmberPaper, [None, None]);
        let violet = look((Accent::Violet, [0; 3]), Palette::EmberPaper, [None, None]);
        assert!(own != violet, "a new accent is a new look");
        assert_eq!(
            colors(&violet),
            [["#BEA8FE", "#413A4D"], ["#8C6FD4", "#E2DAF2"]]
        );
        // A rust too close to one theme's record red leaves that theme its own accent.
        let rust = (Accent::Custom, [0x88, 0x33, 0x11]);
        let [dark, light] = colors(&look(rust, Palette::EmberPaper, [None, None]));
        assert_eq!(dark, ["#8D3716", "#4A3A32"]);
        assert_eq!(light, colors(&own)[1]);
        // A theme file wears it too.
        let file = |accent| UserTheme::from_draft(&theme::templates().studio, accent);
        let plain = (Accent::Orange, [0; 3]);
        let user = |accent| look(accent, Palette::StudioLight, [Some(file(accent)), None]);
        let [filed, _] = colors(&user((Accent::Violet, [0; 3])));
        let studio = theme::theme_colors(None, false);
        let worn = theme::worn_accent(studio, (Accent::Violet, [0; 3])).unwrap();
        assert_eq!(filed, worn.map(css));
        assert_ne!(colors(&user(plain))[0], filed);
    }

    #[test]
    fn f0808_measured_tail_uses_the_observed_wet_signal_relative_to_input() {
        let mut scope = vec![-120.0; 11 + 2 * 1536];
        assert!(measured_tail(&scope).is_none());
        let onset = 64;
        scope[11 + onset] = -10.0;
        scope[11 + 1536 + onset + 5] = -10.0;
        scope[11 + 1536 + onset + 24] = -46.0;
        let measured = measured_tail(&scope).unwrap();
        assert_eq!(&measured[..3], &[Some(37), Some(19), Some(0)]);
        assert_eq!(measured[63], None);
        assert!(measured_tail(&scope[..11 + 1536]).is_none());
    }

    #[test]
    fn f0787_remote_user_skin_geometry_tracks_settings_and_system_theme() {
        use eframe::egui::{Context, RawInput, Theme};
        use std::fs;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let directory = root.join("Themes");
        fs::create_dir(&directory).unwrap();
        for (light, id, family, base) in [
            (
                true,
                "synthetic-day",
                "Day Family",
                theme::Palette::StudioLight,
            ),
            (
                false,
                "synthetic-night",
                "Night Family",
                theme::Palette::StudioDark,
            ),
        ] {
            let mut file = base.data(false).clone();
            file["id"] = json!(id);
            file["formatVersion"] = json!(3);
            file["font"] = json!({"family":family,"values":"Private Values"});
            file["radius"] = json!({"scale":0.5,"steps":{"cell":0,"switch":2.5}});
            file["kind"] = json!(if light { "light" } else { "dark" });
            fs::write(directory.join(format!("{id}.json")), file.to_string()).unwrap();
        }
        let catalog = theme::user::UserThemes::scan(&directory);
        assert!(catalog.problems.is_empty(), "{:?}", catalog.problems);
        let mut settings = Settings::with_state_root(Some(&root));
        settings.current = serde_json::from_value(json!({
            "appearance":{"color_mode":"System"},
            "user_dark_theme":"synthetic-night",
            "user_light_theme":"synthetic-day",
        }))
        .unwrap();
        let ctx = Context::default();
        let packet = |settings: &mut Settings, system_theme| {
            let mut packet = Value::Null;
            let _ = ctx.run(
                RawInput {
                    system_theme: Some(system_theme),
                    ..Default::default()
                },
                |ctx| {
                    settings.apply_stored_appearance(ctx);
                    packet = theme_packet(&Appearance::from_settings(settings, ctx));
                },
            );
            packet
        };
        let dark = packet(&mut settings, Theme::Dark);
        assert_eq!(dark["on"], dark["dark"]);
        let light = packet(&mut settings, Theme::Light);
        assert_eq!(light["on"], light["light"]);
        assert_eq!(light["th"], dark["th"]);
        for (key, expected) in [("dark", "Night Family"), ("light", "Day Family")] {
            let theme = &light["th"][light[key].as_str().unwrap()];
            assert_eq!(theme["font"], expected);
            assert_eq!(
                theme["r"],
                json!({"card":5.0,"group":4.0,"field":3.0,"cell":0.0,
                "valueBar":2.0,"switch":2.5,"fine":1.0})
            );
        }
        let wire = light.to_string();
        assert!(!wire.contains("Private Values"));
        assert!(!wire.contains("synthetic-day"));
        assert!(!wire.contains("synthetic-night"));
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
