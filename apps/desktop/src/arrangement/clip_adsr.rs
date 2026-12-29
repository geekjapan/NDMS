// SPDX-License-Identifier: AGPL-3.0-only
// Typed ADSR values follow Nota ea4778c2: ArrangementView.LaneControl.cs 35-69,
// ClipAdsrKit.cs 244-290 and Controls/ValueEntry.cs 332-361.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::mixer::{self, Scale as Reading};
use eframe::egui::{Area, Id, Key, Modifiers, PointerButton, TextEdit, WidgetInfo};
use ndms_session::ClipAdsr;

/// A value that a handle sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    Attack,
    Decay,
    Sustain,
    Release,
}

impl Value {
    fn of(handle: audio_view::Handle) -> &'static [Self] {
        match handle {
            audio_view::Handle::Attack => &[Self::Attack],
            audio_view::Handle::DecaySustain => &[Self::Decay, Self::Sustain],
            audio_view::Handle::Release => &[Self::Release],
            // The corner that attack and decay share.
            audio_view::Handle::Shared => &[Self::Attack, Self::Decay, Self::Sustain],
            audio_view::Handle::Bend(_) => &[],
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Attack => "Attack",
            Self::Decay => "Decay",
            Self::Sustain => "Sustain",
            Self::Release => "Release",
        }
    }

    fn format(self, adsr: ClipAdsr, bpm: f64) -> String {
        let beats = match self {
            Self::Attack => adsr.attack,
            Self::Decay => adsr.decay,
            Self::Sustain => return Reading::Gain.format(adsr.sustain),
            Self::Release => adsr.release,
        };
        mixer::time_text(beats * 60.0 / bpm.max(1.0))
    }

    /// The shape with this value typed. A time keeps to the room that the other stages leave.
    fn typed(self, text: &str, mut adsr: ClipAdsr, length: f64, bpm: f64) -> Option<ClipAdsr> {
        let seconds = || {
            // A bare number is in the unit that the box showed.
            if self.format(adsr, bpm).ends_with("ms") {
                Some(mixer::parse_parameter_quantity(text, "ms")? / 1000.0)
            } else {
                mixer::parse_parameter_quantity(text, "s")
            }
        };
        let time = |others: f64| {
            let beats = seconds()? * bpm.max(1.0) / 60.0;
            Some(beats.clamp(0.0, (length - others).max(0.0)))
        };
        match self {
            Self::Attack => adsr.attack = time(adsr.decay + adsr.release)?,
            Self::Decay => adsr.decay = time(adsr.attack + adsr.release)?,
            Self::Sustain => adsr.sustain = Reading::Gain.parse(text, 1.0)?,
            Self::Release => adsr.release = time(adsr.attack + adsr.decay)?,
        }
        Some(audio_view::clear_empty_curves(adsr))
    }
}

/// The box over a handle. It holds one value, and Tab goes to the next one of the handle.
#[derive(Clone)]
pub(super) struct Entry {
    clip: ClipId,
    stamp: Stamp,
    handle: audio_view::Handle,
    value: usize,
    /// What the box showed first and what it holds now.
    text: Option<(String, String)>,
}

impl Entry {
    fn show(
        mut self,
        ctx: &egui::Context,
        bounds: Rect,
        stamp: Stamp,
        frame: audio_view::AdsrFrame,
        authored: ClipAdsr,
        bpm: f64,
    ) -> (Option<Self>, Option<ClipAdsr>) {
        let id = Id::new("clip-adsr-entry");
        let field = id.with("field");
        let cancelled = self.stamp != stamp
            || ctx.input(|input| !input.focused)
            || ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        let adsr = frame.fit(authored);
        let values = Value::of(self.handle);
        let Some(value) = values.get(self.value).filter(|_| !cancelled) else {
            ctx.memory_mut(|memory| memory.surrender_focus(field));
            return (None, None);
        };
        let starting = self.text.is_none();
        let (initial, mut draft) = self.text.take().unwrap_or_else(|| {
            let text = value.format(adsr, bpm);
            (text.clone(), text)
        });
        let text = Area::new(id)
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_CENTER)
            .fixed_pos(frame.handle_point(self.handle, adsr))
            .constrain_to(bounds)
            .show(ctx, |ui| {
                // The first pass of an area only measures it.
                if ui.is_sizing_pass() {
                    ui.allocate_space(vec2(84.0, 19.0));
                    return None;
                }
                let mut edit = TextEdit::singleline(&mut draft)
                    .id(field)
                    .desired_width(76.0)
                    .lock_focus(true)
                    .return_key(None)
                    .show(ui);
                if starting {
                    edit.response.request_focus();
                    edit.state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(initial.chars().count()),
                        )));
                    edit.state.store(ui.ctx(), field);
                }
                edit.response.widget_info(|| {
                    let mut info = WidgetInfo::text_edit(true, &initial, &draft, "");
                    info.label = Some(value.name().into());
                    info
                });
                Some(edit.response)
            })
            .inner;
        let Some(text) = text else {
            ctx.request_repaint();
            return (Some(self), None);
        };
        let (enter, step, outside) = ctx.input_mut(|input| {
            let enter = input.consume_key(Modifiers::NONE, Key::Enter);
            let step = if input.consume_key(Modifiers::SHIFT, Key::Tab) {
                Some(-1)
            } else {
                input.consume_key(Modifiers::NONE, Key::Tab).then_some(1)
            };
            let outside = input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !text.rect.contains(pos));
            (enter, step, outside)
        });
        if starting || (text.has_focus() && !enter && step.is_none() && !outside) {
            self.text = Some((initial, draft));
            return (Some(self), None);
        }
        ctx.memory_mut(|memory| memory.surrender_focus(field));
        let edited = ((enter || step.is_some() || outside) && draft != initial)
            .then(|| value.typed(&draft, adsr, frame.length, bpm))
            .flatten()
            .filter(|edited| *edited != authored);
        let next = step
            .and_then(|step| self.value.checked_add_signed(step))
            .filter(|next| *next < values.len())
            .map(|value| Self {
                value,
                stamp: Stamp {
                    revision: stamp.revision + u64::from(edited.is_some()),
                    ..stamp
                },
                ..self
            });
        (next, edited)
    }
}

impl Arrangement {
    /// Whether this click belongs to a handle's value: an Alt-click types it and a right-click
    /// opens its menu. Neither selects the clip.
    pub(super) fn press_adsr(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        (clip, stamp): (ClipId, Stamp),
        frame: audio_view::AdsrFrame,
        adsr: ClipAdsr,
    ) -> bool {
        let typing =
            response.clicked_by(PointerButton::Primary) && ui.input(|input| input.modifiers.alt);
        if !typing && !response.secondary_clicked() {
            return false;
        }
        let handle = response
            .interact_pointer_pos()
            .and_then(|pos| frame.handle_at(pos, adsr));
        if !typing {
            self.adsr_menu = handle.map(|handle| (clip, handle));
        } else if let Some(handle) = handle {
            self.type_adsr(clip, stamp, handle);
        }
        handle.is_some()
    }

    fn type_adsr(&mut self, clip: ClipId, stamp: Stamp, handle: audio_view::Handle) {
        self.adsr_entry = Some(Entry {
            clip,
            stamp,
            handle,
            value: 0,
            text: None,
        });
    }

    /// The menu of the handle under the last right-click, in place of the clip's menu. Returns
    /// `None` when that click was elsewhere on the clip.
    pub(super) fn adsr_menu(
        &mut self,
        ui: &mut Ui,
        (clip, stamp): (ClipId, Stamp),
        adsr: ClipAdsr,
        language: crate::settings::Language,
    ) -> Option<Option<ClipAdsr>> {
        let (_, handle) = self.adsr_menu.filter(|(owner, _)| *owner == clip)?;
        let name = Value::of(handle).first()?.name();
        menu::header(ui, language.text(name), None, language.text("Parameter"));
        if menu::item(ui, Glyph::Edit, language.text("Type value…"), true, "") {
            self.type_adsr(clip, stamp, handle);
        }
        let reset = handle.reset(adsr);
        let label = language.text("Reset to default");
        let chosen = menu::item(ui, Glyph::Cycle, label, reset != adsr, "");
        Some(chosen.then_some(reset))
    }

    /// Draws the open box of this clip and returns what was typed.
    pub(super) fn show_adsr_entry(
        &mut self,
        ctx: &egui::Context,
        bounds: Rect,
        (clip, stamp): (ClipId, Stamp),
        frame: audio_view::AdsrFrame,
        authored: ClipAdsr,
        bpm: f64,
    ) -> Option<ClipAdsr> {
        let entry = self.adsr_entry.take_if(|entry| entry.clip == clip)?;
        let (entry, edited) = entry.show(ctx, bounds, stamp, frame, authored, bpm);
        self.adsr_entry = entry;
        edited
    }
}

/// One step that gives the clip and its linked audio partners the same shape.
pub(super) fn commands(
    session: &ProjectSession,
    song: &Song,
    track: &Track,
    index: usize,
    alone: bool,
    adsr: ClipAdsr,
) -> Vec<Command> {
    linked_targets(session, song, track, index, alone)
        .into_iter()
        .filter(|target| matches!(target.clip.content, ClipContent::Audio { .. }))
        .map(|target| Command::SetAudioClipAdsr {
            clip: target.id,
            adsr,
        })
        .collect()
}
