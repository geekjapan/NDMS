// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Id, Key, Response};
use ndms_engine::{EffectId, EffectTarget, EffectTouch, NodeId, RackAddress, RackControl};
use ndms_racks::HostedEffectAddress;
use ndms_session::{
    AutomationTarget, Command, DeviceId, DeviceKind, ProjectSession, RackEdit, Stamp, TrackId,
};

use super::Panel;
use crate::devices_editor::RackChild;
use crate::devices_editor::racks::builtin_rack;

type Pending = Option<(Stamp, Vec<EffectTouch>)>;
const KEY: &str = "effect-card-previews";
const COMMANDS: &str = "device-card-previews";

pub(crate) fn take_effect_previews(ctx: &Context, session: &ProjectSession) -> Vec<EffectTouch> {
    let (values, commands) = ctx.data_mut(|data| {
        (
            data.remove_temp::<Pending>(Id::new(KEY)).flatten(),
            data.remove_temp::<Vec<(Stamp, Command)>>(Id::new(COMMANDS)),
        )
    });
    let mut values = values
        .filter(|(stamp, _)| *stamp == session.stamp())
        .map(|(_, values)| values)
        .unwrap_or_default();
    values.extend(
        commands
            .into_iter()
            .flatten()
            .filter(|(stamp, _)| *stamp == session.stamp())
            .filter_map(|(_, command)| {
                let (target, value) = match command {
                    // Some controls sound while held but have no automation lane.
                    Command::SetDeviceParameter {
                        device,
                        index: param,
                        value,
                    } => (AutomationTarget::Device { device, param }, value),
                    command => session.recordable_parameter(&command)?,
                };
                let (target, index) = lane_target(session, target)?;
                Some((target, index, value as f32))
            }),
    );
    values
}

/// Let playback hear the edit that a held control on a device card will save.
pub(crate) fn audition(ctx: &Context, stamp: Stamp, command: Command) {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Vec<(Stamp, Command)>>(Id::new(COMMANDS))
            .push((stamp, command));
    });
}

pub(super) fn valid_number_drag(response: &Response, stamp: Stamp) -> bool {
    if !response.is_pointer_button_down_on() && !response.dragged() && !response.drag_stopped() {
        return true;
    }
    let ctx = &response.ctx;
    let key = response.id.with("effect-number-press");
    let (pressed, cancelled) = ctx.input(|i| {
        (
            i.pointer.primary_pressed(),
            !i.focused
                || i.key_pressed(Key::Escape)
                || i.pointer.secondary_pressed()
                || response.drag_stopped() && !i.pointer.primary_released(),
        )
    });
    let valid = ctx.data_mut(|data| {
        if pressed && response.is_pointer_button_down_on() {
            data.insert_temp(key, stamp);
        }
        let valid = !cancelled && response.enabled() && data.get_temp::<Stamp>(key) == Some(stamp);
        if !valid || response.drag_stopped() || response.clicked() {
            data.remove::<Stamp>(key);
        }
        valid
    });
    if !valid && response.dragged() {
        ctx.stop_dragging();
    }
    valid
}

/// Where a held control is heard before its edit is saved on release.
#[derive(Clone, Copy)]
pub(in crate::devices_editor) struct Audition {
    stamp: Stamp,
    /// The device whose automation lanes a held control may record.
    lanes: Option<Lanes>,
    /// The track or the Master around a rack child, whose other tracks can key it.
    rack_track: Option<TrackId>,
    pub(in crate::devices_editor) target: Option<EffectTarget>,
    /// The device in a chain that a controller's knobs can be on.
    child: Option<RackChild>,
}

#[derive(Clone, Copy)]
enum Lanes {
    Parameters(DeviceId),
    Macros(DeviceId),
}

impl Audition {
    pub(in crate::devices_editor) fn insert(session: &ProjectSession, device: DeviceId) -> Self {
        Self {
            stamp: session.stamp(),
            lanes: Some(Lanes::Parameters(device)),
            rack_track: None,
            target: insert_id(session, device).map(EffectTarget::Insert),
            child: None,
        }
    }

    pub(in crate::devices_editor) fn on_child(self, child: RackChild) -> Self {
        Self {
            child: Some(child),
            ..self
        }
    }

    pub(in crate::devices_editor) fn child(self) -> Option<RackChild> {
        self.child
    }

    pub(in crate::devices_editor) fn rack_child(
        session: &ProjectSession,
        track: TrackId,
        rack: DeviceId,
        child: HostedEffectAddress,
    ) -> Self {
        let host = insert_id(session, rack).or_else(|| {
            (session.device_id(track, DeviceKind::Instrument, 0) == Some(rack))
                .then(|| session.track_index(track))
                .flatten()
                .map(|track| EffectId {
                    node: NodeId::Track(track),
                    slot: None,
                })
        });
        Self {
            rack_track: Some(track),
            target: host.map(|host| EffectTarget::Rack { host, child }),
            ..Self::silent(session)
        }
    }

    pub(super) fn nested_sidechain(
        &self,
        session: &ProjectSession,
        kind: i32,
        parts: bool,
    ) -> Option<(TrackId, crate::devices_editor::sidechain::Nested)> {
        let EffectTarget::Rack { host, child } = self.target? else {
            return None;
        };
        let owner = match host.node {
            NodeId::Track(index) => session.track_id(index)?,
            NodeId::Master => TrackId::MASTER,
        };
        let host_index = match (child.drum, host.slot) {
            (Some(outer), _) => ndms_racks::grouping::DRUM_BASE - outer as i32,
            (None, Some(slot)) => slot as i32,
            (None, None) => -1,
        };
        Some((
            owner,
            crate::devices_editor::sidechain::Nested {
                host: host_index,
                chain: child.chain,
                slot: child.slot,
                kind,
                parts,
            },
        ))
    }

    /// A rack's own control, or a chain's instrument or MIDI device.
    pub(in crate::devices_editor) fn rack_control(
        session: &ProjectSession,
        track: TrackId,
        rack: RackAddress,
        control: RackControl,
    ) -> Self {
        Self {
            target: node_id(session, track).map(|node| EffectTarget::RackControl {
                node,
                rack,
                control,
            }),
            ..Self::silent(session)
        }
    }

    /// A macro of a rack on a track or the Master, which has an automation lane.
    pub(in crate::devices_editor) fn with_macro_lanes(self, rack: DeviceId) -> Self {
        Self {
            lanes: Some(Lanes::Macros(rack)),
            ..self
        }
    }

    pub(in crate::devices_editor) fn rhythm_voice(
        session: &ProjectSession,
        track: TrackId,
        voice: u8,
        index: u8,
    ) -> Self {
        Self {
            target: session
                .track_index(track)
                .map(|track| EffectTarget::RhythmVoice {
                    track,
                    voice: usize::from(voice),
                    slot: usize::from(index),
                }),
            ..Self::silent(session)
        }
    }

    pub(super) fn rack_track(&self) -> Option<TrackId> {
        self.rack_track
    }

    /// Cancel and stale-release rules still apply where the playing graph has no address.
    pub(in crate::devices_editor) fn silent(session: &ProjectSession) -> Self {
        Self {
            stamp: session.stamp(),
            lanes: None,
            rack_track: None,
            target: None,
            child: None,
        }
    }

    pub(in crate::devices_editor) fn accepts(self, response: &Response) -> bool {
        valid_number_drag(response, self.stamp)
    }

    /// Follow a number field through its drag. False means that its edit must not be saved.
    pub(in crate::devices_editor) fn follow(
        self,
        response: &Response,
        index: usize,
        touch: Option<(f64, bool)>,
    ) -> bool {
        if !self.accepts(response) {
            return false;
        }
        if let Some((value, released)) = touch {
            self.number_touch(&response.ctx, index, value, released);
        }
        true
    }

    pub(in crate::devices_editor) fn number_touch(
        self,
        ctx: &Context,
        index: usize,
        value: f64,
        released: bool,
    ) {
        self.moved(ctx, index, value);
        if let Some(lanes) = self.lanes
            && crate::record::parameters::graph_recording(ctx, self.stamp)
        {
            let command = match lanes {
                Lanes::Parameters(device) => Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                },
                Lanes::Macros(rack) => Command::EditRack {
                    rack,
                    edit: RackEdit::SetMacro {
                        index,
                        value: Some(value),
                        name: None,
                    },
                },
            };
            crate::record::parameters::touch(ctx, self.stamp, command, released);
        } else if !released {
            self.preview(ctx, index, value);
        }
    }

    /// A press that a curve plays under leaves this value, even when no edit follows.
    pub(super) fn moved(self, ctx: &Context, index: usize, value: f64) {
        if let Some(target) = self.target {
            let touch = (target, index as u32, value as f32);
            crate::control_automation::moved(ctx, self.stamp, touch);
        }
    }

    fn preview(self, ctx: &Context, index: usize, value: f64) {
        let Self { stamp, target, .. } = self;
        let Some(target) = target else {
            return;
        };
        ctx.data_mut(|data| {
            let (owner, values) = data
                .get_temp_mut_or_default::<Pending>(Id::new(KEY))
                .get_or_insert_with(|| (stamp, Vec::new()));
            if *owner != stamp {
                *owner = stamp;
                values.clear();
            }
            values.push((target, index as u32, value as f32));
        });
    }
}

pub(crate) fn node_id(session: &ProjectSession, track: TrackId) -> Option<NodeId> {
    if track == TrackId::MASTER {
        return Some(NodeId::Master);
    }
    session.track_index(track).map(NodeId::Track)
}

/// The playing insert of a track or the Master.
pub(crate) fn insert_id(session: &ProjectSession, device: DeviceId) -> Option<EffectId> {
    let (node, slot) = if let Some((track, slot)) = session.audio_device_slot(device) {
        (NodeId::Track(track), slot)
    } else {
        let slot = (0..)
            .map_while(|slot| session.master_audio_device_id(slot))
            .position(|id| id == device)?;
        (NodeId::Master, slot)
    };
    Some(EffectId {
        node,
        slot: Some(slot),
    })
}

/// The playing control behind a device's automation lane.
pub(crate) fn lane_target(
    session: &ProjectSession,
    target: AutomationTarget,
) -> Option<(EffectTarget, u32)> {
    let manifest = session.document().manifest();
    let (node, owner, kind, slot, param) = match target {
        AutomationTarget::Device { device, param } => {
            let (track, kind, slot) = session.device_slot(device)?;
            let owner = &manifest["tracks"][track];
            (NodeId::Track(track), owner, kind, slot, param)
        }
        AutomationTarget::MasterDevice { index, param } => {
            let owner = &manifest["master"];
            (NodeId::Master, owner, DeviceKind::Audio, index, param)
        }
        _ => return None,
    };
    let row = match kind {
        DeviceKind::Instrument => &owner["instrument"],
        DeviceKind::Audio => &owner["devices"][slot],
        DeviceKind::Midi => &owner["midiEffects"][slot],
    };
    let target = match (kind, node) {
        _ if builtin_rack(kind, row).is_some() => {
            let rack = match target {
                AutomationTarget::Device { device, .. } => device,
                _ => session.master_audio_device_id(slot)?,
            };
            rack_macros(session, rack)?
        }
        (DeviceKind::Audio, _) => EffectTarget::Insert(EffectId {
            node,
            slot: Some(slot),
        }),
        (DeviceKind::Instrument, NodeId::Track(track)) => EffectTarget::Instrument { track },
        (DeviceKind::Midi, NodeId::Track(track)) => EffectTarget::Midi { track, slot },
        (_, NodeId::Master) => return None,
    };
    Some((target, u32::try_from(param).ok()?))
}

/// Where the macros of a rack on a track or the Master are heard while one is held.
pub(crate) fn rack_macros(session: &ProjectSession, rack: DeviceId) -> Option<EffectTarget> {
    let (node, address) = if let Some(id) = insert_id(session, rack) {
        (id.node, RackAddress::Audio(id.slot?))
    } else {
        let (track, stage, _) = session.song_midi_device(rack)?;
        let address = if stage == DeviceKind::Instrument {
            RackAddress::Instrument
        } else {
            let mut devices = (0..).map_while(|slot| session.device_id(track, stage, slot));
            RackAddress::Midi(devices.position(|id| id == rack)?)
        };
        (node_id(session, track)?, address)
    };
    Some(EffectTarget::RackControl {
        node,
        rack: address,
        control: RackControl::Macro,
    })
}

impl Panel<'_> {
    pub(super) fn number_touch(&self, index: usize, value: f64, released: bool) {
        self.audition
            .number_touch(&self.ctx, index, value, released);
    }

    pub(super) fn preview(&self, index: usize, value: f64) {
        self.audition.preview(&self.ctx, index, value);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{button, frame, key, plot, session};
    use super::*;
    use crate::devices_editor::tests::test_context;
    use eframe::egui::{self, Event};
    use ndms_session::{Command, DeviceKind};

    #[test]
    fn graph_previews_expire_on_release_escape_or_a_revision_change() {
        for kind in [1, 3] {
            let ctx = test_context();
            let mut song = session(kind);
            let start = plot(&frame(&ctx, &song, vec![]).0).center();
            let end = start - egui::vec2(25., 30.);
            let drag = |song: &ProjectSession| {
                frame(
                    &ctx,
                    song,
                    vec![Event::PointerMoved(start), button(start, true)],
                );
                assert!(
                    frame(&ctx, song, vec![Event::PointerMoved(end)])
                        .1
                        .is_empty()
                );
                assert!(!song.can_undo());
            };
            drag(&song);
            let touches = take_effect_previews(&ctx, &song);
            assert_eq!(touches.len(), 2, "{kind}: {touches:?}");
            assert!(
                frame(&ctx, &song, key(egui::Key::Escape, egui::Modifiers::NONE))
                    .1
                    .is_empty()
            );
            assert!(take_effect_previews(&ctx, &song).is_empty());
            assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
            drag(&song);
            let active = take_effect_previews(&ctx, &song);
            let edits = frame(&ctx, &song, vec![button(end, false)]).1;
            assert_eq!(edits.len(), 2);
            for ((id, index, value), command) in active.into_iter().zip(&edits) {
                assert_eq!(
                    id,
                    EffectTarget::Insert(EffectId {
                        node: NodeId::Track(0),
                        slot: Some(0)
                    })
                );
                assert!(
                    matches!(command,Command::SetDeviceParameter{index:i,value:v,..} if *i==index as usize && *v as f32 ==value)
                );
            }
            assert!(take_effect_previews(&ctx, &song).is_empty());
            drag(&song);
            let device = song
                .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
                .unwrap();
            song.apply_manual(
                song.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 6,
                    value: 0.,
                }],
            )
            .unwrap();
            assert!(take_effect_previews(&ctx, &song).is_empty());
            assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
        }
    }

    #[test]
    fn compressor_and_delay_graph_drags_change_rolling_audio_until_escape() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("preview.nota");
        std::fs::create_dir_all(root.join("samples")).unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.4, -0.3]; 144_000],
        }
        .write_wav(&root.join("samples/input.wav"))
        .unwrap();
        for (kind, params) in [
            (1, vec![-18., 3., 1., 40.]),
            (
                3,
                vec![0., 0.01, 0.01, 0., 0., 1., 0., 0., 0., 0., 0., 0., 1.],
            ),
        ] {
            std::fs::write(root.join("project.json"),serde_json::json!({
                "formatVersion":39,"tracks":[{"type":0,"audioClips":[{"sample":"samples/input.wav","startBeat":0}],
                "devices":[{"builtinKind":kind,"params":params,"future":9}]}]
            }).to_string()).unwrap();
            let song = ProjectSession::new(ndms_project::ProjectDocument::open(&root).unwrap());
            let manifest = song.document().manifest().clone();
            let stamp = ndms_realtime::GraphStamp {
                generation: song.stamp().generation,
                revision: song.stamp().revision,
            };
            let (mut control, mut audio) = ndms_realtime::connect(
                ndms_engine::Renderer::prepare(song.document(), 48_000).unwrap(),
                stamp,
            );
            control.play();
            let mut play = || {
                let mut block = [[0.; 2]; 128];
                for _ in 0..256 {
                    audio.process(&mut block);
                }
                block[127][0]
            };
            let ctx = test_context();
            let rect = plot(&frame(&ctx, &song, vec![]).0);
            let start = rect.center() - egui::vec2(0., 10.);
            let end = start - egui::vec2(rect.width() * 0.35, 64.);
            let baseline = play();
            for events in [
                vec![Event::PointerMoved(start), button(start, true)],
                vec![Event::PointerMoved(end)],
            ] {
                assert!(frame(&ctx, &song, events).1.is_empty());
                assert!(
                    control.preview_effect_parameters(stamp, &take_effect_previews(&ctx, &song))
                );
            }
            let active = play();
            frame(&ctx, &song, key(egui::Key::Escape, egui::Modifiers::NONE));
            assert!(control.preview_effect_parameters(stamp, &take_effect_previews(&ctx, &song)));
            let restored = play();
            eprintln!("graph kind {kind} input {baseline}, drag {active}, escape {restored}");
            assert!(baseline > 0.05 && (active - baseline).abs() > 0.05);
            assert!((restored - baseline).abs() < 1e-4);
            assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
            assert!(!song.can_undo());
            assert_eq!(&manifest, song.document().manifest());
        }
    }
}

#[cfg(test)]
pub(in crate::devices_editor) mod drag;
#[cfg(test)]
mod graphs;
