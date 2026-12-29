// SPDX-License-Identifier: AGPL-3.0-only
// Motion sampling and record-arm actions follow TwinInstrumentCard.cs at ea4778c2.

use std::sync::Arc;

use super::{Controls, Live};
use crate::{mixer, theme};
use eframe::egui::{self, ComboBox, Id, Ui};
use ndms_effects::ActionSender;
use ndms_engine::TwinInput;
use ndms_instruments::twin_authoring::{MotionLane, motion_target};
use ndms_session::twin::{TwinEdit, TwinSequenceEdit as Edit};

#[derive(Clone)]
struct Recording {
    owner: Id,
    seen: bool,
    input: Arc<TwinInput>,
    actions: ActionSender,
    lane: u8,
    last: Option<u8>,
}

fn record_id() -> Id {
    Id::new("twin-motion-recording")
}

/// A hidden card cannot receive another click. Release its override even if
/// the user closed the entire device panel or switched projects.
pub(super) fn begin_frame(ctx: &egui::Context) {
    let id = record_id();
    ctx.data_mut(|data| {
        if let Some(mut rec) = data.remove_temp::<Option<Recording>>(id).flatten() {
            if !rec.seen && rec.actions.enqueue(14, -1, 0.) {
                return;
            }
            rec.seen = false;
            data.insert_temp(id, Some(rec));
        }
    });
}

pub(super) fn show(
    ui: &mut Ui,
    controls: &mut Controls<'_>,
    live: Live<'_>,
    pattern: u8,
    step: u8,
    playing: Option<u8>,
    side: &str,
) -> Option<MotionLane> {
    let chain = controls.chain;
    let lanes = chain.session.twin_motion_lanes(chain.track, pattern).ok()?;
    let owner = ui.id().with(("motion", pattern));
    let mut lane = ui.data(|d| d.get_temp::<u8>(owner)).unwrap_or_default();
    let mut recording = ui.data_mut(|d| d.remove_temp::<Option<Recording>>(record_id()).flatten());
    let mut armed = recording.as_ref().is_some_and(|r| r.owner == owner);
    let source = live
        .reader
        .and_then(|(track, r)| Some((r.twin_input(track)?, r.instrument_actions(track)?)));
    let params = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|p| p.kind == super::KIND)?
        .parameters;
    let name = |i: usize| params.get(i).map_or("Unknown", |p| p.id);
    let mut commit = None;
    ui.horizontal_wrapped(|ui| {
        ui.label("Motion");
        for i in 0..4 {
            ui.selectable_value(&mut lane, i, format!("M{}", i + 1));
        }
        let current = &lanes[usize::from(lane)];
        let mut target = current.target;
        if ui.available_size_before_wrap().x < 150. {
            ui.end_row();
        }
        ComboBox::from_id_salt("target")
            .width(144.)
            .truncate()
            .selected_text(target.map_or("No target", name))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut target, None, crate::settings::loc("No target"));
                for id in [
                    format!("{}.morph", &side[..2]),
                    "padx".into(),
                    "pady".into(),
                    "padz".into(),
                ] {
                    let (index, _) = controls.parameter(&id);
                    ui.selectable_value(&mut target, Some(index), id);
                }
                for (index, p) in params
                    .iter()
                    .enumerate()
                    .filter(|(i, p)| p.id.starts_with(side) && motion_target(*i))
                {
                    ui.selectable_value(&mut target, Some(index), p.id);
                }
            });
        if target != current.target {
            commit = Some(Edit::MotionTarget { lane, target });
        }
        let mut smooth = current.smooth;
        if ui
            .checkbox(&mut smooth, crate::settings::loc("Smooth"))
            .changed()
        {
            commit = Some(Edit::Smooth { lane, smooth });
        }
        if ui
            .add_enabled(
                armed || source.is_some(),
                egui::Button::selectable(armed, crate::settings::loc("Rec motion")),
            )
            .clicked()
        {
            armed = !armed;
        }
        if ui.button("Clear lane").clicked() {
            commit = Some(Edit::ClearMotion(lane));
        }
    });
    ui.data_mut(|d| d.insert_temp(owner, lane));
    let current = &lanes[usize::from(lane)];
    let enabled = ui.input(|i| i.focused && !i.key_pressed(egui::Key::Escape));
    armed &= enabled;
    if armed && let Some((input, actions)) = source {
        let changed = recording
            .as_ref()
            .is_none_or(|r| r.owner != owner || !Arc::ptr_eq(&r.input, input));
        let move_lane = recording.as_ref().is_some_and(|r| r.lane != lane);
        if changed && let Some(previous) = recording.take() {
            previous.actions.enqueue(14, -1, 0.);
        }
        if (changed || move_lane) && actions.enqueue(14, i32::from(lane), 0.) {
            recording = Some(Recording {
                owner,
                seen: true,
                input: input.clone(),
                actions: actions.clone(),
                lane,
                last: playing,
            });
        }
    }
    if !armed
        && let Some(rec) = &recording
        && rec.owner == owner
        && rec.actions.enqueue(14, -1, 0.)
    {
        recording = None;
    }
    let mut sample = None;
    if let Some(index) = current.target.filter(|&i| motion_target(i)) {
        ui.horizontal_wrapped(|ui| {
            let id = name(index);
            let original = controls.params[index].value();
            let (value, response, touch) =
                mixer::number_response_with_touch(ui, original, 0.0..=1., 0.005, 3, id);
            super::super::parameters::record_touch(ui, controls.card, chain, index, touch);
            super::super::parameters::instrument_control(
                ui,
                &response,
                controls.card,
                chain,
                index,
            );
            if let Some(value) = value {
                controls.set(index, value);
            }
            let value = touch.map(|(v, _)| v).or(value).unwrap_or(original) as f32;
            sample = Some(value);
            if ui.button("Write step").clicked() {
                commit = Some(Edit::MotionValue {
                    lane,
                    step,
                    value: sample,
                });
            }
            if let Some(v) = current.values[usize::from(step)] {
                ui.label(format!("{:.1}%", v * 100.));
                if ui.button("Erase step").clicked() {
                    commit = Some(Edit::MotionValue {
                        lane,
                        step,
                        value: None,
                    });
                }
            }
        });
    }
    if let Some(mut rec) = recording {
        if armed && rec.owner == owner {
            rec.seen = true;
            ui.ctx().request_repaint();
            if source.is_some() {
                if rec.lane == lane
                    && playing != rec.last
                    && commit.is_none()
                    && let (Some(step), Some(value)) = (playing, sample)
                    && current.values[usize::from(step)]
                        .is_none_or(|v| (v - value).abs() > 0.5 / 65534.)
                {
                    commit = Some(Edit::MotionValue {
                        lane,
                        step,
                        value: Some(value),
                    });
                }
                rec.last = playing;
            }
        }
        ui.data_mut(|d| d.insert_temp(record_id(), Some(rec)));
    } else if armed {
        ui.colored_label(theme::color(theme::WARNING), "Motion recorder unavailable");
    }
    if let Some(change) = commit {
        controls.edit(TwinEdit::Sequence { pattern, change });
    }
    Some(current.clone())
}
