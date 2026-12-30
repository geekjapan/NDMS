// SPDX-License-Identifier: AGPL-3.0-only
// Device drop placement follows Nota DeviceChainView.Drop.cs and DeviceInsertService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{Arc, OnceLock};

use eframe::egui::{self, Context, Rect, Response, Ui};
use ndms_plugins::PluginId;
use ndms_racks::RackKind;
use ndms_session::preset::{
    CustomPreset, FactoryPreset, PresetPatch, PresetTarget, RackPreset, custom_preset_kind,
};
use ndms_session::{
    Command, DeviceId, DeviceKind, FactoryKitRecipe, PreparedFactoryKit,
    PreparedFactoryMosaicPreset, ProjectSession, RackEdit, RhythmEdit, Stamp, TrackId, TrackKind,
};
use serde_json::Value;

use super::mosaic_packs::{MOSAIC, PackPreset};
use crate::arrangement::add_track::AddTrack;
use crate::custom_devices::added::{Known, Place};
use crate::devices_editor::{TrackDrop, pristine_instrument, stage_values};

const REQUEST: &str = "browser-device-drop";
pub(crate) const RHYTHM: i32 = 12;

type TaggedPatch = (PresetPatch, (String, String));

pub(crate) type MosaicLoad = Arc<OnceLock<Result<PreparedFactoryMosaicPreset, String>>>;

#[derive(Clone)]
pub(crate) enum Source {
    Builtin(DeviceKind, i32),
    Rhythm(Arc<OnceLock<Result<PreparedFactoryKit, String>>>),
    Plugin(DeviceKind, PluginId, String),
    PluginPreset {
        stage: DeviceKind,
        plugin_name: String,
        preset_name: String,
        state: Arc<ndms_plugins::PluginState>,
    },
    Factory(&'static FactoryPreset),
    Pack(Arc<PackPreset>),
    /// A factory or pack preset of Mosaic whose samples are being prepared.
    Mosaic(Box<Source>, MosaicLoad),
    /// An SF2 or SFZ file, read before anything in the project changes (SoundFontInsert.cs).
    SoundFont(PreparedFactoryMosaicPreset),
    User(PresetPatch, String),
    Whole(WholeDevice),
    Saved(crate::custom_devices::library::Drag),
}

/// A preset that replaces the whole device, not only its controls.
#[derive(Clone)]
pub(crate) enum WholeDevice {
    Rack {
        kind: DeviceKind,
        builtin: i32,
        preset: Arc<RackPreset>,
    },
    Custom {
        kind: DeviceKind,
        preset: Arc<CustomPreset>,
    },
}

impl WholeDevice {
    fn kind(&self) -> DeviceKind {
        match self {
            Self::Rack { kind, .. } | Self::Custom { kind, .. } => *kind,
        }
    }

    fn builtin(&self) -> i32 {
        match self {
            Self::Rack { builtin, .. } => *builtin,
            Self::Custom { kind, .. } => custom_preset_kind(*kind),
        }
    }

    /// A Custom instrument preset without a state adds an empty device (PresetService.cs:481-492).
    fn is_empty(&self) -> bool {
        matches!(self, Self::Custom { kind: DeviceKind::Instrument, preset } if preset.state.is_empty())
    }

    pub(super) fn command(&self, target: PresetTarget) -> Command {
        match self {
            Self::Rack {
                kind,
                builtin,
                preset,
            } => Command::ApplyRackPreset {
                target,
                kind: *kind,
                builtin_kind: *builtin,
                preset: preset.clone(),
            },
            Self::Custom { kind, preset } => Command::ApplyCustomPreset {
                target,
                kind: *kind,
                preset: preset.clone(),
            },
        }
    }
}

impl Source {
    pub(super) fn start(self, response: &Response, stamp: Stamp) {
        response.dnd_set_drag_payload(Drag {
            stamp,
            source: self,
        });
    }

    #[cfg(test)]
    pub(crate) fn set_payload(self, ctx: &Context, stamp: Stamp) {
        egui::DragAndDrop::set_payload(
            ctx,
            Drag {
                stamp,
                source: self,
            },
        );
    }

    pub(crate) fn queue(self, ctx: &Context, stamp: Stamp, target: Target) {
        self.on(stamp, target).queue(ctx);
    }

    pub(crate) fn on(self, stamp: Stamp, target: Target) -> Request {
        Request {
            stamp,
            source: self,
            target,
        }
    }

    pub(crate) fn stage(&self) -> DeviceKind {
        match self {
            Self::Builtin(stage, _)
            | Self::Plugin(stage, _, _)
            | Self::PluginPreset { stage, .. } => *stage,
            Self::Factory(preset) => preset.kind,
            Self::Mosaic(preset, _) => preset.stage(),
            Self::User(patch, _) => patch.kind,
            Self::Whole(device) => device.kind(),
            Self::Saved(saved) => saved.entry.stage(),
            Self::Rhythm(_) | Self::Pack(_) | Self::SoundFont(_) => DeviceKind::Instrument,
        }
    }

    pub(crate) fn plugin(&self) -> Option<PluginId> {
        match self {
            Self::Plugin(_, id, _) => Some(*id),
            Self::PluginPreset { state, .. } => Some(state.plugin_id()),
            _ => None,
        }
    }

    fn builtin(&self) -> Option<i32> {
        match self {
            Self::Builtin(_, kind) => Some(*kind),
            Self::Rhythm(_) => Some(RHYTHM),
            Self::Factory(preset) => Some(preset.builtin_kind),
            Self::Pack(_) | Self::SoundFont(_) => Some(MOSAIC),
            Self::Mosaic(preset, _) => preset.builtin(),
            Self::User(patch, _) => Some(patch.builtin_kind),
            Self::Whole(device) => Some(device.builtin()),
            Self::Plugin(..) | Self::PluginPreset { .. } | Self::Saved(_) => None,
        }
    }

    fn voice_effect(&self) -> Option<u32> {
        let Self::Builtin(DeviceKind::Audio, kind) = self else {
            return None;
        };
        u32::try_from(*kind)
            .ok()
            .filter(|kind| ndms_effects::builtin_is_supported(*kind))
    }

    fn is_preset(&self) -> bool {
        matches!(
            self,
            Self::Factory(_) | Self::Pack(_) | Self::Mosaic(..) | Self::User(..) | Self::Whole(_)
        )
    }

    fn mosaic(&self) -> Result<Option<PreparedFactoryMosaicPreset>, String> {
        match self {
            Self::Mosaic(_, load) => load
                .get()
                .ok_or("Mosaic is still preparing samples.")?
                .clone()
                .map(Some),
            Self::SoundFont(preset) => Ok(Some(preset.clone())),
            _ => Ok(None),
        }
    }

    fn patch(&self) -> Result<Option<TaggedPatch>, String> {
        let preset = match self {
            Self::Mosaic(preset, _) => return preset.patch(),
            Self::Pack(preset) => (preset.patch.clone(), (String::new(), preset.name.clone())),
            Self::Factory(preset) => (
                preset
                    .placement_patch()
                    .ok_or("Factory preset is unavailable.")?,
                (preset.id.clone(), preset.name().into()),
            ),
            Self::User(patch, name) => (patch.clone(), (String::new(), name.clone())),
            _ => return Ok(None),
        };
        Ok(Some(preset))
    }

    /// Nota appends the effect, then moves it to its place (DeviceInsertService.Place).
    fn insert_on_master(
        &self,
        session: &ProjectSession,
        index: usize,
    ) -> Result<Vec<Command>, String> {
        let append = match self {
            Self::PluginPreset { .. } | Self::Saved(_) => {
                return Ok(vec![self.insert(session, TrackId::MASTER, index)?]);
            }
            Self::Plugin(_, plugin_id, name) => Command::AppendMasterHostedEffect {
                plugin_id: *plugin_id,
                name: name.clone(),
            },
            Self::Whole(device) => device.command(PresetTarget::Append(TrackId::MASTER)),
            _ => Command::AppendMasterBuiltinEffect {
                kind: self.builtin().expect("built-in Master effect"),
                preset: self.patch()?,
            },
        };
        Ok(vec![append, Command::PlaceMasterEffect { index }])
    }

    pub(super) fn insert(
        &self,
        session: &ProjectSession,
        track: TrackId,
        index: usize,
    ) -> Result<Command, String> {
        Ok(match self {
            Self::Plugin(stage, plugin_id, name) => Command::InsertNamedHostedPlugin {
                track,
                index: (*stage == DeviceKind::Audio).then_some(index),
                plugin_id: *plugin_id,
                name: name.clone(),
            },
            Self::PluginPreset {
                stage,
                plugin_name,
                preset_name,
                state,
            } => Command::ApplyHostedPreset {
                track,
                index: (*stage == DeviceKind::Audio).then_some(index),
                existing: None,
                plugin_id: state.plugin_id(),
                plugin_name: plugin_name.clone(),
                preset_name: preset_name.clone(),
                bytes: state.as_bytes().to_vec(),
            },
            Self::Saved(saved) => return saved.command(session, track, index),
            _ => Command::InsertDevice {
                track,
                kind: self.stage(),
                builtin_kind: self.builtin().expect("built-in or preset"),
                index,
            },
        })
    }
}

#[derive(Clone)]
struct Drag {
    stamp: Stamp,
    source: Source,
}

#[derive(Clone, Copy)]
pub(crate) enum Placement {
    End,
    Insert(usize),
    Replace(usize),
    ActivateInstrument,
    /// The instrument menu and the palette name the instrument to replace, racks included.
    /// `ask` is false when the user has already agreed to clear its routing and automation.
    ReplaceInstrument {
        ask: bool,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Track {
        track: TrackId,
        scene: usize,
        placement: Placement,
    },
    Rack {
        track: TrackId,
        rack: RackTarget,
    },
    RhythmVoice {
        track: TrackId,
        voice: u8,
    },
    Master,
    NewAudioTrack,
    NewTrack {
        beat: f64,
        after: Option<TrackId>,
    },
    AddTrack(AddTrack),
}

#[derive(Clone, Copy)]
pub(crate) struct RackTarget {
    pub(crate) device: DeviceId,
    pub(crate) outer_chain: Option<usize>,
    pub(crate) kind: RackKind,
    pub(crate) placement: RackPlacement,
}

#[derive(Clone, Copy)]
pub(crate) enum RackPlacement {
    Chain(usize),
    NewChain { pad: Option<u8> },
}

impl Target {
    pub(crate) fn track(track: TrackId) -> Self {
        Self::Track {
            track,
            scene: 0,
            placement: Placement::End,
        }
    }

    pub(super) fn instrument_activation(browser: &super::BrowserTarget<'_>, alt: bool) -> Self {
        let selected = browser.selected_track.filter(|_| !browser.master_selected);
        Self::activation(browser.session, selected, alt)
    }

    /// `DeviceInsertService.ActivationTarget`: the selected track when it plays a plain
    /// instrument, otherwise a new one.
    pub(super) fn activation(
        session: &ProjectSession,
        selected: Option<TrackId>,
        alt: bool,
    ) -> Self {
        if !alt
            && let Some(track) = selected
            && unfrozen_track_node(session, track).is_some_and(|node| {
                node["type"] == 1 && !matches!(node["instrument"]["kind"].as_i64(), Some(3 | 4))
            })
        {
            Self::Track {
                track,
                scene: 0,
                placement: Placement::ActivateInstrument,
            }
        } else {
            Self::NewTrack {
                beat: 0.0,
                after: None,
            }
        }
    }

    pub(super) fn preset_activation(
        browser: &super::BrowserTarget<'_>,
        stage: DeviceKind,
    ) -> Option<Self> {
        if browser.blocked {
            return None;
        }
        if stage == DeviceKind::Instrument {
            return Some(Self::NewTrack {
                beat: 0.,
                after: None,
            });
        }
        if browser.master_selected {
            return (stage == DeviceKind::Audio).then_some(Self::Master);
        }
        let track = browser.selected_track?;
        let node = unfrozen_track_node(browser.session, track)?;
        (stage == DeviceKind::Audio || node["type"] == 1).then_some(Self::track(track))
    }

    fn accepts(self, session: &ProjectSession, source: &Source) -> bool {
        let stage = source.stage();
        match self {
            Self::Master
            | Self::Track {
                track: TrackId::MASTER,
                ..
            } => {
                // A Custom effect needs its source here. A saved one brings it.
                stage == DeviceKind::Audio
                    && (source.plugin().is_some()
                        || matches!(source, Source::Saved(_))
                        || source.builtin().is_some_and(|kind| kind != 28))
            }
            Self::Track { track, .. } => unfrozen_track_node(session, track)
                .is_some_and(|node| stage == DeviceKind::Audio || node["type"] == 1),
            Self::Rack { track, rack } => {
                (track == TrackId::MASTER || unfrozen_track_node(session, track).is_some())
                    && rack.accepts(source)
            }
            // RackCardView.cs DropEffectOnChain with RhythmVoiceAccess, whose HostsPlugins is off.
            Self::RhythmVoice { track, voice } => {
                source.voice_effect().is_some()
                    && unfrozen_track_node(session, track).is_some()
                    && session
                        .rhythm_voice_fx(track, voice)
                        .is_ok_and(|effects| effects.len() < 8)
            }
            Self::NewAudioTrack => {
                stage == DeviceKind::Audio
                    && matches!(
                        source,
                        Source::Builtin(..) | Source::Plugin(..) | Source::Saved(_)
                    )
            }
            Self::NewTrack { .. } | Self::AddTrack(_) => stage == DeviceKind::Instrument,
        }
    }

    pub(crate) fn is_browser(self) -> bool {
        !matches!(
            self,
            Self::AddTrack(_)
                | Self::Track {
                    placement: Placement::ReplaceInstrument { .. },
                    ..
                }
        )
    }
}

fn track_node(session: &ProjectSession, track: TrackId) -> Option<&Value> {
    let index = session.track_index(track)?;
    session.document().manifest()["tracks"].get(index)
}

pub(crate) fn unfrozen_track_node(session: &ProjectSession, track: TrackId) -> Option<&Value> {
    track_node(session, track)
        .filter(|node| node["frozenState"].is_null() || node["frozenState"] == "")
}

fn hosted(node: &Value) -> bool {
    node["pluginId"].as_str().is_some_and(|id| !id.is_empty())
}

#[derive(Clone)]
pub(crate) struct Request {
    stamp: Stamp,
    source: Source,
    target: Target,
}

pub(crate) struct Plan {
    pub(crate) stamp: Stamp,
    pub(crate) commands: Vec<Command>,
    pub(crate) target: Target,
    pub(crate) confirmation: Option<&'static str>,
    pub(crate) created_track: Option<TrackId>,
    /// A saved device that needs no other review.
    pub(crate) added: Option<(Place, Known)>,
}

/// Prepare the samples of a Mosaic sound off the UI thread. The work stops when the result is
/// dropped. None for a source that has no samples of its own.
pub(crate) fn load_sound(source: &Source, ctx: &Context) -> Option<MosaicLoad> {
    match source {
        Source::Pack(_) => {}
        Source::Factory(row)
            if (row.kind, row.builtin_kind) == (DeviceKind::Instrument, MOSAIC) => {}
        _ => return None,
    }
    let source = source.clone();
    let load = MosaicLoad::default();
    let worker = Arc::downgrade(&load);
    let repaint = ctx.clone();
    let task = std::thread::Builder::new()
        .name("browser-mosaic".into())
        .spawn(move || {
            let cancelled = || worker.strong_count() == 0;
            let prepared = match &source {
                Source::Pack(preset) => preset.prepare(&cancelled),
                Source::Factory(row) => ndms_session::factory_mosaic_presets()
                    .iter()
                    .find(|preset| preset.name == row.name())
                    .ok_or_else(|| "This Mosaic sound is unavailable.".to_owned())
                    .and_then(|preset| {
                        PreparedFactoryMosaicPreset::prepare(preset, cancelled)
                            .map_err(|error| error.to_string())
                    }),
                _ => unreachable!("only a Mosaic sound is prepared"),
            };
            if let Some(load) = worker.upgrade() {
                let _ = load.set(prepared);
                repaint.request_repaint();
            }
        });
    if let Err(error) = task {
        let _ = load.set(Err(error.to_string()));
    }
    Some(load)
}

impl Request {
    fn queue(mut self, ctx: &Context) {
        if matches!(self.source, Source::Builtin(DeviceKind::Instrument, RHYTHM))
            && matches!(
                self.target,
                Target::NewTrack { .. } | Target::Track { .. } | Target::AddTrack(_)
            )
        {
            let kit = Arc::new(OnceLock::new());
            let worker = Arc::clone(&kit);
            let repaint = ctx.clone();
            if let Err(error) = std::thread::Builder::new()
                .name("ndms-rhythm-insert".into())
                .spawn(move || {
                    let result = FactoryKitRecipe::find(super::audition::DEFAULT_RHYTHM_KIT)
                        .ok_or_else(|| "Default Rhythm kit not found.".to_owned())
                        .and_then(|recipe| {
                            recipe
                                .prepare(|| Arc::strong_count(&worker) == 1)
                                .map_err(|error| error.to_string())
                        });
                    let _ = worker.set(result);
                    repaint.request_repaint();
                })
            {
                let _ = kit.set(Err(error.to_string()));
            }
            self.source = Source::Rhythm(kit);
        }
        if let Some(load) = load_sound(&self.source, ctx) {
            self.source = Source::Mosaic(Box::new(self.source), load);
        }
        ctx.data_mut(|data| data.insert_temp(REQUEST.into(), Some(self)));
        ctx.request_repaint();
    }

    pub(crate) fn take(ctx: &Context) -> Option<Self> {
        ctx.data_mut(|data| {
            let request = data.get_temp_mut_or_default::<Option<Self>>(REQUEST.into());
            if let Source::Rhythm(kit) = &request.as_ref()?.source {
                kit.get()?;
}
            if matches!(request, Some(Self {source: Source::Mosaic(_, load), ..}) if load.get().is_none()) {
                return None;
            }
            request.take()
        })
    }

    /// Block until the worker has prepared the queued sound or failed.
    #[cfg(test)]
    pub(crate) fn wait_until_ready(ctx: &Context) {
        let request = ctx.data(|data| data.get_temp::<Option<Self>>(REQUEST.into()).flatten());
        match request.expect("a queued device").source {
            Source::Rhythm(kit) => drop(kit.wait()),
            Source::Mosaic(_, load) => drop(load.wait()),
            _ => {}
        }
    }

    pub(crate) fn plugin(&self) -> Option<PluginId> {
        self.source.plugin()
    }

    pub(crate) fn matches_plugin(&self, item: &ndms_plugins::PluginDescriptor) -> bool {
        self.plugin() == Some(item.id)
            && crate::settings::plugin_visibility::plugin_stage(item) == Some(self.source.stage())
    }

    pub(crate) fn plan(&self, session: &ProjectSession) -> Result<Plan, String> {
        if self.stamp != session.stamp() {
            return Err("The project changed before the device was dropped.".into());
        }
        if !self.target.accepts(session, &self.source) {
            return Err("This target cannot take the dropped device.".into());
        }
        let mut commands = Vec::new();
        let mut confirmation = None;
        let mut created_track = None;
        // Nota gives a rack or Custom preset its own track when the track has a rack
        // (DeviceInsertService.cs:139-141 and 610-625).
        let target = match self.target {
            Target::Track { track, .. }
                if matches!(self.source, Source::Whole(_))
                    && self.source.stage() == DeviceKind::Instrument
                    && track_node(session, track).is_some_and(|node| {
                        matches!(node["instrument"]["kind"].as_i64(), Some(3 | 4))
                    }) =>
            {
                Target::NewTrack {
                    beat: 0.0,
                    after: None,
                }
            }
            target => target,
        };
        match target {
            Target::NewAudioTrack => {
                let reservation = session.reserve_track();
                let track = reservation.id();
                commands.push(Command::CreateReservedTrack {
                    reservation,
                    kind: TrackKind::Audio,
                    name: "Audio".into(),
                });
                commands.push(self.source.insert(session, track, 0)?);
                created_track = Some(track);
            }
            Target::NewTrack { beat, after } => {
                let reservation = session.reserve_track();
                let track = reservation.id();
                let name = match &self.source {
                    Source::Plugin(_, _, name)
                    | Source::PluginPreset {
                        plugin_name: name, ..
                    } => name.clone(),
                    _ => TrackKind::DEFAULT_INSTRUMENT_NAME.to_owned(),
                };
                commands.push(Command::CreateReservedTrack {
                    reservation,
                    kind: TrackKind::Instrument,
                    name,
                });
                commands.push(self.source.insert(session, track, 0)?);
                self.apply_preset(track, 0, &mut commands)?;
                if !matches!(
                    self.source,
                    Source::Factory(_)
                        | Source::Mosaic(..)
                        | Source::User(..)
                        | Source::Whole(_)
                        | Source::PluginPreset { .. }
                ) {
                    commands.push(Command::CreateMidiClip {
                        track,
                        start_beat: beat,
                        length_beats: 4.0,
                    });
                }
                if let Some(after) = after {
                    let index = session
                        .track_index(after)
                        .ok_or("The drop column no longer exists.")?;
                    commands.push(Command::PlaceReservedTrack {
                        reservation,
                        index: index + 1,
                    });
                }
                created_track = Some(track);
            }
            Target::AddTrack(add) => {
                let (track, setup) = crate::arrangement::add_track::commands(
                    session,
                    add,
                    Default::default(),
                    |_| None,
                )
                .map_err(|error| error.to_string())?;
                commands.extend(setup);
                self.apply_preset(track, 0, &mut commands)?;
                created_track = Some(track);
            }
            Target::Master => {
                let end =
                    stage_values(&session.document().manifest()["master"], DeviceKind::Audio).len();
                commands.extend(self.source.insert_on_master(session, end)?);
            }
            Target::Rack { rack, .. } => {
                self.place_in_rack(session, rack, &mut commands, &mut confirmation)?;
            }
            Target::RhythmVoice { track, voice } => commands.push(Command::EditRhythm {
                track,
                edit: RhythmEdit::AddVoiceFx {
                    voice,
                    kind: self.source.voice_effect().expect("accepted voice effect"),
                },
            }),
            Target::Track {
                track, placement, ..
            } => {
                let stage = self.source.stage();
                let master = track == TrackId::MASTER;
                let node = if master {
                    &session.document().manifest()["master"]
                } else {
                    track_node(session, track).expect("accepted track")
                };
                if stage == DeviceKind::Instrument {
                    self.instrument(
                        session,
                        track,
                        node,
                        placement,
                        &mut commands,
                        &mut confirmation,
                    )?;
                } else {
                    let values = stage_values(node, stage);
                    let index = match placement {
                        Placement::End => values.len(),
                        Placement::ActivateInstrument | Placement::ReplaceInstrument { .. } => {
                            return Err("This action requires an instrument.".into());
                        }
                        Placement::Insert(index) => index,
                        Placement::Replace(index) => {
                            let device = session
                                .device_id(track, stage, index)
                                .ok_or("The device no longer exists.")?;
                            commands.push(Command::RemoveDevice { device });
                            confirmation = Some("Replace the device at the drop position?");
                            index
                        }
                    };
                    if master {
                        commands.extend(self.source.insert_on_master(session, index)?);
                    } else {
                        commands.push(self.source.insert(session, track, index)?);
                        self.apply_preset(track, index, &mut commands)?;
                    }
                }
            }
        }
        let added = match &self.source {
            Source::Saved(saved) => commands.iter().find_map(|command| saved.added(command)),
            _ => None,
        };
        Ok(Plan {
            stamp: self.stamp,
            added,
            commands,
            target,
            confirmation,
            created_track,
        })
    }

    fn instrument(
        &self,
        session: &ProjectSession,
        track: TrackId,
        node: &Value,
        placement: Placement,
        commands: &mut Vec<Command>,
        confirmation: &mut Option<&'static str>,
    ) -> Result<(), String> {
        let current = &node["instrument"];
        let activation = matches!(placement, Placement::ActivateInstrument);
        let replacement = match placement {
            Placement::ReplaceInstrument { ask } => Some(ask),
            _ => None,
        };
        let special = hosted(current) || current["kind"] == 20;
        if replacement.is_none() && matches!(current["kind"].as_i64(), Some(3 | 4)) {
            let device = session
                .device_id(track, DeviceKind::Instrument, 0)
                .ok_or("The instrument rack no longer exists.")?;
            return self.place_in_rack(
                session,
                RackTarget {
                    device,
                    outer_chain: None,
                    kind: if current["kind"] == 4 {
                        RackKind::Drum
                    } else {
                        RackKind::Instrument
                    },
                    placement: RackPlacement::NewChain { pad: None },
                },
                commands,
                confirmation,
            );
        }
        let empty = current.is_null() || current["kind"] == -2;
        if let Source::Whole(device) = &self.source
            && device.is_empty()
            && current["kind"] == device.builtin()
        {
            return Err("This preset holds no saved Custom instrument.".into());
        }
        let same_preset_kind = self.source.is_preset()
            && current["kind"].as_i64() == self.source.builtin().map(i64::from);
        if replacement.is_none() && !empty && !pristine_instrument(current) {
            *confirmation = Some("Replace the current instrument sound?");
        }
        if !same_preset_kind {
            if let Some(kind) = self.source.builtin()
                && !empty
                && !special
                && kind != 20
            {
                commands.push(Command::ReplaceBuiltinInstrument {
                    track,
                    kind: kind as u32,
                });
            } else {
                if !empty && !pristine_instrument(current) {
                    let device = session
                        .device_id(track, DeviceKind::Instrument, 0)
                        .ok_or("The instrument no longer exists.")?;
                    commands.push(Command::RemoveDevice { device });
                }
                commands.push(self.source.insert(session, track, 0)?);
            }
        }
        self.apply_preset(track, 0, commands)?;
        // Only a built-in instrument keeps what points at the one before it.
        let clears = !commands
            .iter()
            .any(|command| matches!(command, Command::ReplaceBuiltinInstrument { .. }));
        let custom = self.source.builtin() == Some(20);
        if replacement.map_or(activation || special || custom, |ask| ask && clears) && !empty {
            let preview = session
                .preview(self.stamp, commands)
                .map_err(|error| error.to_string())?;
            let index = session.track_index(track).expect("accepted track");
            let after = preview.document().manifest();
            let before = session.document().manifest();
            let mut tracks = before["tracks"].clone();
            tracks[index]["instrument"] = after["tracks"][index]["instrument"].clone();
            if tracks != after["tracks"]
                || before["master"] != after["master"]
                || session.document().midi_map_rows() != preview.document().midi_map_rows()
            {
                *confirmation = Some(
                    "Replace the current instrument and clear its incompatible routing or automation?",
                );
            }
        }
        Ok(())
    }

    fn apply_preset(
        &self,
        track: TrackId,
        index: usize,
        commands: &mut Vec<Command>,
    ) -> Result<(), String> {
        if let Source::Rhythm(kit) = &self.source {
            commands.push(Command::LoadFactoryKit {
                track,
                kit: kit.get().ok_or("Rhythm kit is still loading.")?.clone()?,
            });
        } else if let Some(preset) = self.source.mosaic()? {
            commands.push(Command::LoadFactoryMosaicPreset {
                track,
                chain: None,
                preset,
            });
        }
        if let Source::Whole(device) = &self.source
            && !device.is_empty()
        {
            commands.push(device.command(PresetTarget::InPlace { track, index }));
        }
        if let Some((patch, tag)) = self.source.patch()? {
            commands.push(Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index },
                patch,
                tag: Some(tag),
            });
        }
        Ok(())
    }

    fn place_in_rack(
        &self,
        session: &ProjectSession,
        target: RackTarget,
        commands: &mut Vec<Command>,
        confirmation: &mut Option<&'static str>,
    ) -> Result<(), String> {
        if !target.accepts(&self.source) {
            return Err("This device cannot be inserted into the rack chain.".into());
        }
        let state = session
            .rack_state(target.device)
            .map_err(|error| error.to_string())?;
        let rack = if let Some(outer) = target.outer_chain {
            state
                .chains
                .get(outer)
                .and_then(|chain| chain.instrument.payload.rack())
                .ok_or("The nested rack no longer exists.")?
        } else {
            &state
        };
        if rack.kind != target.kind {
            return Err("The drop target no longer contains the same kind of rack.".into());
        }

        let mut push = |edit| commands.push(target.command(edit));
        let free_pad = |pad: Option<u8>| {
            let free = |note: &u8| {
                rack.chains
                    .iter()
                    .all(|chain| chain.trigger != i32::from(*note))
            };
            match pad {
                Some(note) => (36..100)
                    .contains(&note)
                    .then_some(note)
                    .filter(free)
                    .ok_or("No free drum pad is available at the drop position."),
                None => (36..52).find(free).ok_or("All 16 drum pads are used."),
            }
        };
        // Any instrument that lands on a filled pad replaces the whole pad (RackCardView.Drum.cs:802-815).
        let mut replace_pad = |index: usize| {
            let trigger = rack.chains[index].trigger;
            if !(36..100).contains(&trigger) {
                return Err("Drop onto a pad in banks C1 to C4.");
            }
            *confirmation = Some("Replace this drum pad, including its effects and mappings?");
            Ok(trigger as u8)
        };
        if let Source::Plugin(stage, plugin_id, _) = self.source {
            if let RackPlacement::Chain(index) = target.placement
                && index >= rack.chains.len()
            {
                return Err("The rack chain no longer exists.".into());
            }
            let next = rack.chains.len();
            if stage == DeviceKind::Audio {
                let chain = match target.placement {
                    RackPlacement::Chain(index) => index,
                    RackPlacement::NewChain { .. } => {
                        push(RackEdit::AddChain {
                            instrument_kind: None,
                        });
                        next
                    }
                };
                push(RackEdit::AddHostedEffect { chain, plugin_id });
                return Ok(());
            }
            // A plug-in adds a layer even on an occupied Instrument Rack row.
            // On a drum pad it replaces the chain at the same trigger note.
            let (chain, note) = match (target.kind, target.placement) {
                (RackKind::Drum, RackPlacement::NewChain { pad }) => (next, Some(free_pad(pad)?)),
                (RackKind::Drum, RackPlacement::Chain(index)) => {
                    let note = replace_pad(index)?;
                    push(RackEdit::RemoveChain { chain: index });
                    (next - 1, Some(note))
                }
                _ => (next, None),
            };
            push(RackEdit::AddHostedInstrumentChain { plugin_id });
            if let Some(note) = note {
                push(RackEdit::SetChainTrigger { chain, note });
            }
            return Ok(());
        }

        let stage = self.source.stage();
        let builtin = self
            .source
            .builtin()
            .expect("accepted built-in rack device");
        let instrument = stage == DeviceKind::Instrument;
        let (chain, slot) = match target.placement {
            RackPlacement::NewChain { pad } => {
                let chain = rack.chains.len();
                push(RackEdit::AddChain {
                    instrument_kind: instrument.then_some(builtin),
                });
                if target.kind == RackKind::Drum {
                    let note = free_pad(pad)?;
                    push(RackEdit::SetChainTrigger { chain, note });
                }
                (chain, 0)
            }
            RackPlacement::Chain(chain)
                if instrument
                    && target.kind == RackKind::Drum
                    && !self.source.is_preset()
                    && chain < rack.chains.len() =>
            {
                let note = replace_pad(chain)?;
                let last = rack.chains.len() - 1;
                push(RackEdit::RemoveChain { chain });
                push(RackEdit::AddChain {
                    instrument_kind: Some(builtin),
                });
                push(RackEdit::SetChainTrigger { chain: last, note });
                (last, 0)
            }
            RackPlacement::Chain(chain) => {
                let current = rack
                    .chains
                    .get(chain)
                    .ok_or("The rack chain no longer exists.")?;
                if instrument {
                    let clear_mappings = (current.instrument.kind != builtin
                        || current.instrument.payload.rack().is_some())
                        && rack
                            .mappings
                            .iter()
                            .any(|mapping| mapping.chain == chain as i32 && mapping.device == -1);
                    if clear_mappings {
                        *confirmation = Some(
                            "Replace the instrument on this rack chain and clear its macro mappings?",
                        );
                        push(RackEdit::SetChainInstrument {
                            chain,
                            instrument_kind: -1,
                        });
                    } else if current.instrument.kind >= 0
                        || !current.instrument.plugin_id.is_empty()
                        || current.sampler.is_some()
                    {
                        *confirmation = Some("Replace the instrument on this rack chain?");
                    }
                    let same_preset_kind =
                        self.source.is_preset() && current.instrument.kind == builtin;
                    if !same_preset_kind {
                        push(RackEdit::SetChainInstrument {
                            chain,
                            instrument_kind: builtin,
                        });
                    }
                }
                let slot = match stage {
                    DeviceKind::Instrument => 0,
                    DeviceKind::Audio => current.effects.len(),
                    DeviceKind::Midi => current.midi.len(),
                };
                (chain, slot)
            }
        };
        if let Source::Whole(WholeDevice::Rack { preset, .. }) = &self.source {
            let preset = preset.clone();
            push(RackEdit::LoadDrumRackPreset { chain, preset });
            return Ok(());
        }
        if let Source::Whole(WholeDevice::Custom { preset, .. }) = &self.source
            && !preset.state.is_empty()
        {
            let preset = preset.clone();
            push(RackEdit::AddCustomPreset { chain, preset });
            return Ok(());
        }
        if !instrument {
            push(RackEdit::AddChild {
                chain,
                kind: stage,
                builtin_kind: builtin,
            });
        }
        if let Some(preset) = self.source.mosaic()? {
            push(RackEdit::LoadMosaicPreset { chain, preset });
        } else if let Some((mut patch, _)) = self.source.patch()? {
            if let Some(preset) = patch.sampler() {
                push(RackEdit::LoadSamplerPreset {
                    chain,
                    preset: preset.clone(),
                });
                return Ok(());
            }
            let source = patch.grain_source.take();
            let sample = patch.grain_sample.take();
            if (source.is_some() || sample.is_some()) && !(instrument && builtin == 10) {
                return Err("This preset needs a Grain instrument.".into());
            }
            let values = patch
                .rack_parameters()
                .ok_or("This preset needs instrument state that rack chains cannot load.")?;
            push(RackEdit::SetDeviceParameters {
                chain,
                kind: stage,
                slot,
                values,
            });
            if let Some(patterns) = patch.twin_patterns() {
                push(RackEdit::LoadTwinPatterns {
                    chain,
                    patterns: patterns.clone(),
                });
            }
            if let Some(sample) = sample {
                push(RackEdit::LoadGrainSample {
                    chain,
                    sample,
                    source,
                });
            } else if let Some(source) = source {
                push(RackEdit::LoadGrainSource { chain, source });
            }
        }
        Ok(())
    }
}

impl RackTarget {
    fn accepts(self, source: &Source) -> bool {
        let Some(kind) = source.builtin() else {
            return match source {
                Source::Plugin(DeviceKind::Instrument, ..) => {
                    matches!(self.kind, RackKind::Instrument | RackKind::Drum)
                }
                // Only a MIDI rack hosts no plug-in effect (IRackAccess.cs:76, 388). Pads
                // hold instruments, so a new pad needs one.
                Source::Plugin(DeviceKind::Audio, ..) => match self.kind {
                    RackKind::Audio | RackKind::Instrument => true,
                    RackKind::Drum => matches!(self.placement, RackPlacement::Chain(_)),
                    RackKind::Midi => false,
                },
                _ => false,
            };
        };
        match (self.kind, source.stage()) {
            (RackKind::Instrument | RackKind::Drum, DeviceKind::Instrument) => {
                !matches!(kind, 3 | 19 | 20) && (kind != 4 || self.kind == RackKind::Instrument)
            }
            (RackKind::Audio | RackKind::Instrument | RackKind::Drum, DeviceKind::Audio) => {
                kind != 5
                    && (kind != 28 || matches!(source, Source::Builtin(..) | Source::Whole(_)))
                    && (self.kind != RackKind::Drum
                        || matches!(self.placement, RackPlacement::Chain(_)))
            }
            (RackKind::Midi, DeviceKind::Midi) => (0..=5).contains(&kind),
            (RackKind::Instrument, DeviceKind::Midi) => {
                (0..=5).contains(&kind)
                    && !matches!(self.placement, RackPlacement::Chain(chain) if chain >= 16)
            }
            _ => false,
        }
    }

    fn command(self, edit: RackEdit) -> Command {
        match self.outer_chain {
            Some(outer_chain) => Command::EditNestedDrumRack {
                rack: self.device,
                outer_chain,
                edit,
            },
            None => Command::EditRack {
                rack: self.device,
                edit,
            },
        }
    }
}

fn hovered(ui: &Ui, rect: Rect, stamp: Stamp) -> Option<std::sync::Arc<Drag>> {
    if !ui.is_enabled() || !rect.is_positive() || !ui.rect_contains_pointer(rect) {
        return None;
    }
    egui::DragAndDrop::payload::<Drag>(ui.ctx()).filter(|drag| drag.stamp == stamp)
}

fn is_release(ui: &Ui) -> bool {
    ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
}

pub(crate) fn drop_on(
    ui: &Ui,
    rect: Rect,
    session: &ProjectSession,
    target: Target,
    stage: Option<DeviceKind>,
    insert_at: Option<f32>,
) -> bool {
    drop_marked(ui, rect, session, target, stage, || {
        highlight(ui, rect, insert_at);
    })
}

/// Takes a dragged device, and calls `mark` while it hovers.
fn drop_marked(
    ui: &Ui,
    rect: Rect,
    session: &ProjectSession,
    target: Target,
    stage: Option<DeviceKind>,
    mark: impl FnOnce(),
) -> bool {
    if stage.is_none_or(|stage| stage == DeviceKind::Instrument)
        && target.accepts(session, &Source::Builtin(DeviceKind::Instrument, MOSAIC))
        && super::mosaic::Instrument::place_on(ui, rect, session.stamp(), target)
    {
        return true;
    }
    if matches!(target, Target::Master) && TrackDrop::drop_on(ui, rect, session, TrackId::MASTER) {
        mark();
        return true;
    }
    let Some(drag) = hovered(ui, rect, session.stamp()) else {
        return false;
    };
    if stage.is_some_and(|stage| stage != drag.source.stage())
        || !target.accepts(session, &drag.source)
    {
        return false;
    }
    mark();
    if is_release(ui) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        drag.source.clone().queue(ui.ctx(), drag.stamp, target);
    }
    true
}

pub(crate) fn timeline_drop(
    ui: &Ui,
    rect: Rect,
    session: &ProjectSession,
    track: TrackId,
    scene: usize,
    beat: f64,
    place_after: bool,
) -> bool {
    // An instrument has no home on a Return of the Arrangement (ArrangementView.cs:1644-1645).
    // The Session starts a track after it (SessionView.Grid.cs:306-307).
    let bus = !place_after && track_node(session, track).is_some_and(|node| node["type"] == 2);
    let on_track = Target::Track {
        track,
        scene,
        placement: Placement::End,
    };
    let instrument = if !bus
        && track_node(session, track).is_some_and(|node| {
            node["type"] != 1
                || (!place_after && matches!(node["instrument"]["kind"].as_i64(), Some(3 | 4)))
        }) {
        Target::NewTrack {
            beat,
            after: place_after.then_some(track),
        }
    } else {
        on_track
    };
    if instrument.accepts(session, &Source::Builtin(DeviceKind::Instrument, MOSAIC))
        && super::mosaic::Instrument::place_on(ui, rect, session.stamp(), instrument)
    {
        return true;
    }
    if TrackDrop::drop_on(ui, rect, session, track) {
        highlight(ui, rect, None);
        return true;
    }
    let Some(drag) = hovered(ui, rect, session.stamp()) else {
        return false;
    };
    let target = if drag.source.stage() == DeviceKind::Instrument {
        instrument
    } else {
        on_track
    };
    drop_on(ui, rect, session, target, None, None)
}

/// A quarter of the card at each side inserts beside it, and the middle replaces it
/// (ChainInsertion.cs:22). The gaps, `gap` wide, belong to the nearer card.
#[allow(clippy::too_many_arguments)]
pub(crate) fn card_drop(
    ui: &Ui,
    card: Rect,
    gap: f32,
    stacked: bool,
    session: &ProjectSession,
    track: TrackId,
    stage: DeviceKind,
    slot: usize,
) -> bool {
    let axis = usize::from(stacked);
    let side = 0.25 * card.size()[axis];
    let mut around = card;
    around.min[axis] -= 0.5 * gap;
    around.max[axis] += 0.5 * gap;
    let (mut before, mut middle, mut after) = (around, card, around);
    before.max[axis] = card.min[axis] + side;
    middle.min[axis] = before.max[axis];
    middle.max[axis] = card.max[axis] - side;
    after.min[axis] = middle.max[axis];
    for (zone, placement, line) in [
        (before, Placement::Insert(slot), Some(false)),
        (middle, Placement::Replace(slot), None),
        (after, Placement::Insert(slot + 1), Some(true)),
    ] {
        let target = Target::Track {
            track,
            scene: 0,
            placement,
        };
        let mark = || match line {
            Some(after) => insertion_line(ui, card, gap, stacked, after),
            None => highlight(ui, card, None),
        };
        if drop_marked(ui, zone, session, target, Some(stage), mark) {
            return true;
        }
    }
    false
}

/// The mark beside a card where a dragged device lands: in the middle of the gap before the
/// card, or after it.
pub(crate) fn insertion_line(ui: &Ui, card: Rect, gap: f32, stacked: bool, after: bool) {
    let axis = usize::from(stacked);
    let at = if after {
        card.max[axis] + 0.5 * gap
    } else {
        card.min[axis] - 0.5 * gap
    };
    let color = crate::theme::role_color("AccentBright", crate::theme::color(crate::theme::AMBER));
    let stroke = egui::Stroke::new(3.0, color);
    if stacked {
        ui.painter().hline(card.x_range().shrink(6.0), at, stroke);
    } else {
        ui.painter().vline(at, card.y_range().shrink(6.0), stroke);
    }
}

pub(crate) fn is_dragging(ctx: &Context) -> bool {
    egui::DragAndDrop::has_payload_of_type::<Drag>(ctx)
}

pub(crate) fn highlight(ui: &Ui, rect: Rect, insert_at: Option<f32>) {
    let stroke = egui::Stroke::new(2.0, crate::theme::color(crate::theme::AMBER));
    if let Some(y) = insert_at {
        ui.painter().hline(rect.x_range(), y, stroke);
    } else {
        ui.painter()
            .rect_stroke(rect, 2.0, stroke, egui::StrokeKind::Inside);
    }
}

#[cfg(test)]
mod chain_tests;
#[cfg(test)]
mod grain_tests;
#[cfg(test)]
mod master_tests;

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;

    use super::*;

    #[test]
    fn f1647_effect_on_empty_rack_creates_one_bypassed_chain_in_one_edit() {
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(serde_json::json!({
                    "formatVersion":39,"tracks":[{"type":0,"devices":[{"builtinKind":5}]}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let plugin = PluginId::Vst2(42);
        let request = Request {
            stamp: session.stamp(),
            source: Source::Plugin(DeviceKind::Audio, plugin, "Fixture".into()),
            target: Target::Rack {
                track,
                rack: RackTarget {
                    device,
                    outer_chain: None,
                    kind: RackKind::Audio,
                    placement: RackPlacement::NewChain { pad: None },
                },
            },
        };
        let plan = request.plan(&session).unwrap();
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        let inserted = session.rack_state(device).unwrap();
        assert_eq!(inserted.chains.len(), 1);
        let effect = &inserted.chains[0].effects[0];
        assert_eq!(effect.plugin_id, plugin.to_string());
        assert!(effect.bypassed);
        session.undo(session.stamp()).unwrap();
        assert!(session.rack_state(device).unwrap().chains.is_empty());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(device).unwrap(), inserted);
    }

    /// DeviceInsertService.Place (506-519) replaces any card, whatever it holds.
    #[test]
    fn f1799_drop_on_the_middle_of_a_card_replaces_racks_plugins_and_custom_effects() {
        let effects = [
            serde_json::json!({"builtinKind":5}),
            serde_json::json!({"builtinKind":28}),
            serde_json::json!({"builtinKind":-1,"pluginId":PluginId::Vst2(42).to_string(),
                "bypassed":true}),
        ];
        let midi = [serde_json::json!({"kind":6}), serde_json::json!({"kind":7})];
        let cases = (effects.into_iter().map(|card| (DeviceKind::Audio, card)))
            .chain(midi.into_iter().map(|card| (DeviceKind::Midi, card)));
        for (stage, card) in cases {
            let mut track = serde_json::json!({"type":1,"instrument":{"kind":6}});
            let list = match stage {
                DeviceKind::Midi => "midiEffects",
                _ => "devices",
            };
            track[list] = serde_json::json!([card]);
            let document = ProjectDocument::new()
                .with_manifest(serde_json::json!({"formatVersion":39,"tracks":[track]}))
                .unwrap();
            let mut session = ProjectSession::new(document);
            let before = session.document().manifest().clone();
            let track = session.track_id(0).unwrap();
            let plan = Request {
                stamp: session.stamp(),
                source: Source::Builtin(stage, 0),
                target: Target::Track {
                    track,
                    scene: 0,
                    placement: Placement::Replace(0),
                },
            }
            .plan(&session)
            .unwrap_or_else(|error| panic!("{card}: {error}"));
            assert!(plan.confirmation.is_some(), "{card}");
            session.apply_manual(plan.stamp, &plan.commands).unwrap();
            let values = stage_values(track_node(&session, track).unwrap(), stage);
            assert_eq!(values.len(), 1, "{card}");
            assert_eq!(
                values[0][if stage == DeviceKind::Midi {
                    "kind"
                } else {
                    "builtinKind"
                }],
                0,
                "{card}"
            );
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before, "{card}");
        }
    }

    #[test]
    fn f1814_delayed_rhythm_preparation_cannot_edit_a_newer_revision() {
        let ctx = Context::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let target = Target::NewTrack {
            beat: 0.,
            after: None,
        };
        Source::Builtin(DeviceKind::Instrument, 12).queue(&ctx, session.stamp(), target);
        session
            .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 90. }])
            .unwrap();
        Request::wait_until_ready(&ctx);
        let request = Request::take(&ctx).unwrap();
        assert!(request.plan(&session).is_err());
        assert!(session.track_id(0).is_none());
        assert!(Request::take(&ctx).is_none());
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
    }

    #[test]
    fn applying_a_grain_preset_to_a_new_drum_pad_is_one_edit() {
        use ndms_session::preset::{GrainSource, factory_catalog};

        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply_manual(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 4 }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let before = session.document().manifest().clone();
        let chain = session.rack_state(device).unwrap().chains.len();
        let preset = factory_catalog()
            .iter()
            .find(|p| p.id == "grain/Glitch Spray")
            .unwrap();
        let plan = Request {
            stamp: session.stamp(),
            source: Source::Factory(preset),
            target: Target::Rack {
                track,
                rack: RackTarget {
                    device,
                    outer_chain: None,
                    kind: RackKind::Drum,
                    placement: RackPlacement::NewChain { pad: None },
                },
            },
        }
        .plan(&session)
        .unwrap();
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        let rack = session.rack_state(device).unwrap();
        let child = &rack.chains[chain].instrument;
        assert_eq!(child.kind, 10);
        let params = ndms_instruments::parameter_values(10, child.payload.bytes()).unwrap();
        for (value, expected) in params.iter().zip(preset.patch(false).unwrap().values) {
            if let Some(expected) = expected {
                assert_eq!(*value, expected);
            }
        }
        let source =
            &session.document().manifest()["tracks"][0]["instrument"]["rackGrainSamples"][0];
        assert_eq!(source["chain"], chain);
        assert_eq!(GrainSource::from_sampler(source), Some(GrainSource::Bits));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(device).unwrap(), rack);
    }

    #[test]
    fn f2356_drop_custom_audio_on_instrument_rack_appends_an_unapproved_effect() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply_manual(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 3 }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let before = session.rack_state(device).unwrap();
        let plan = Request {
            stamp: session.stamp(),
            source: Source::Builtin(DeviceKind::Audio, 28),
            target: Target::Rack {
                track,
                rack: RackTarget {
                    device,
                    outer_chain: None,
                    kind: RackKind::Instrument,
                    placement: RackPlacement::NewChain { pad: None },
                },
            },
        }
        .plan(&session)
        .unwrap();
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        let after = session.rack_state(device).unwrap();
        let child = &after.chains[before.chains.len()].effects[0];
        assert_eq!(child.kind, 28);
        let mut approvals = crate::custom_devices::Approvals::default();
        assert_eq!(approvals.reviews(&session).pending.len(), 1);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(device).unwrap(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(device).unwrap(), after);
    }

    #[test]
    fn f1799_rack_chain_preset_is_applied_once_without_replacing_the_rack() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply_manual(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 3 }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();

        let instrument = Request {
            stamp: session.stamp(),
            source: Source::Builtin(DeviceKind::Instrument, 6),
            target: Target::track(track),
        }
        .plan(&session)
        .unwrap();
        session
            .apply_manual(instrument.stamp, &instrument.commands)
            .unwrap();
        let initial = session.rack_state(rack).unwrap();
        let chain = initial.chains.len() - 1;
        assert_eq!(initial.chains[chain].instrument.kind, 6);

        let preset = ndms_session::preset::factory_catalog()
            .iter()
            .find(|preset| preset.id == "eq/Master Tilt")
            .unwrap();
        let expected = preset.patch(false).unwrap().values;
        let plan = Request {
            stamp: session.stamp(),
            source: Source::Factory(preset),
            target: Target::Rack {
                track,
                rack: RackTarget {
                    device: rack,
                    outer_chain: None,
                    kind: RackKind::Instrument,
                    placement: RackPlacement::Chain(chain),
                },
            },
        }
        .plan(&session)
        .unwrap();
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        assert_eq!(
            session.device_id(track, DeviceKind::Instrument, 0),
            Some(rack)
        );
        let edited = session.rack_state(rack).unwrap();
        let effects = &edited.chains[chain].effects;
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].kind, 0);
        for (actual, expected) in effects[0].params.iter().zip(expected) {
            if let Some(expected) = expected {
                assert_eq!(*actual, expected);
            }
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), initial);
    }
}
