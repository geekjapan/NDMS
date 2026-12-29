// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Id, Key, Response};
use ndms_engine::{EffectId, EffectTarget, EffectTouch, NodeId};
use ndms_session::{ProjectSession, Stamp};

use super::{Card, Panel};

type Pending = Option<(Stamp, Vec<EffectTouch>)>;
const KEY: &str = "effect-card-previews";

pub(crate) fn take_effect_previews(ctx: &Context, session: &ProjectSession) -> Vec<EffectTouch> {
    ctx.data_mut(|data| data.remove_temp::<Pending>(Id::new(KEY)).flatten())
        .filter(|(stamp, _)| *stamp == session.stamp())
        .map(|(_, values)| values)
        .unwrap_or_default()
}

pub(in crate::devices_editor) fn valid_number_drag(response: &Response, stamp: Stamp) -> bool {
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

pub(in crate::devices_editor) fn number_touch(
    ctx: &Context,
    session: &ProjectSession,
    card: Card<'_>,
    index: usize,
    value: f64,
    released: bool,
) {
    if crate::record::parameters::graph_recording(ctx, session.stamp()) {
        crate::record::parameters::touch(
            ctx,
            session.stamp(),
            ndms_session::Command::SetDeviceParameter {
                device: card.id,
                index,
                value,
            },
            released,
        );
    } else if !released {
        preview(ctx, session, card, index, value);
    }
}

fn preview(ctx: &Context, session: &ProjectSession, card: Card<'_>, index: usize, value: f64) {
    if card.value["bypassed"] == true {
        return;
    }
    let Some((track, slot)) = session.audio_device_slot(card.id) else {
        return;
    };
    let id = EffectId {
        node: NodeId::Track(track),
        slot: Some(slot),
    };
    let stamp = session.stamp();
    ctx.data_mut(|data| {
        let (owner, values) = data
            .get_temp_mut_or_default::<Pending>(Id::new(KEY))
            .get_or_insert_with(|| (stamp, Vec::new()));
        if *owner != stamp {
            *owner = stamp;
            values.clear();
        }
        values.push((EffectTarget::Insert(id), index as u32, value as f32));
    });
}

impl Panel<'_> {
    pub(super) fn number_touch(&self, index: usize, value: f64, released: bool) {
        number_touch(&self.ctx, self.session, self.card, index, value, released);
    }

    pub(super) fn preview(&self, index: usize, value: f64) {
        preview(&self.ctx, self.session, self.card, index, value);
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
mod drag;
