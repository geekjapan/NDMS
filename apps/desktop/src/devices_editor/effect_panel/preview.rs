// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Id};
use ndms_engine::{EffectId, NodeId};
use ndms_session::{ProjectSession, Stamp};

use super::Panel;

type Touch = (EffectId, u32, f32);
type Pending = Option<(Stamp, Vec<Touch>)>;
const KEY: &str = "effect-card-previews";

pub(crate) fn take_effect_previews(ctx: &Context, session: &ProjectSession) -> Vec<Touch> {
    ctx.data_mut(|data| data.remove_temp::<Pending>(Id::new(KEY)).flatten())
        .filter(|(stamp, _)| *stamp == session.stamp())
        .map(|(_, values)| values)
        .unwrap_or_default()
}

impl Panel<'_> {
    pub(super) fn preview(&self, index: usize, value: f64) {
        if !matches!(super::kind(self.card), Some(1 | 3 | 11))
            || self.card.value["bypassed"] == true
            || crate::record::parameters::graph_recording(&self.ctx, self.stamp)
        {
            return;
        }
        let Some((track, slot)) = self.session.audio_device_slot(self.card.id) else {
            return;
        };
        let id = EffectId {
            node: NodeId::Track(track),
            slot: Some(slot),
        };
        self.ctx.data_mut(|data| {
            let (stamp, values) = data
                .get_temp_mut_or_default::<Pending>(Id::new(KEY))
                .get_or_insert_with(|| (self.stamp, Vec::new()));
            if *stamp != self.stamp {
                *stamp = self.stamp;
                values.clear();
            }
            values.push((id, index as u32, value as f32));
        });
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
                    EffectId {
                        node: NodeId::Track(0),
                        slot: Some(0)
                    }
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
}
