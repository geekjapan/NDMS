// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{Slider, Ui};
use ndms_engine::BendRoute;
use ndms_session::{Command, NoteId};

use super::{ClipSet, clip_set::RollNote};

pub(super) mod lilt;

pub(super) struct Controls {
    depth: f64,
    rate: f64,
    phase: f64,
    delay: f64,
    fade: f64,
    controller: i32,
    vibrato_message: Option<String>,
    output: Option<BendOutput>,
    pub(super) lilt: lilt::Lilt,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            depth: 25.0,
            rate: 5.5,
            phase: 0.0,
            delay: 50.0,
            fade: 50.0,
            controller: -1,
            vibrato_message: None,
            output: None,
            lilt: lilt::Lilt::default(),
        }
    }
}

fn selected<'a>(clips: &ClipSet<'a>, notes: &BTreeSet<NoteId>) -> Vec<RollNote<'a>> {
    ClipSet::unique_notes(notes.iter().filter_map(|&id| clips.note(id))).collect()
}

impl Controls {
    #[cfg(test)]
    pub(super) fn set_controller_for_test(&mut self, controller: i32) {
        self.controller = controller;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        clips: &ClipSet<'_>,
        notes: &BTreeSet<NoteId>,
        out: &mut Vec<Command>,
    ) -> Option<u16> {
        let mut opened_cc = None;
        let menu =
            ui.menu_button(loc("Pitch expression"), |ui| {
                let target = clips.active.target;
                let mut groups = BTreeMap::new();
                let selected = selected(clips, notes);
                for note in &selected {
                    groups
                        .entry(note.clip.target.id)
                        .or_insert_with(Vec::new)
                        .push(note.id);
                }
                let pitch_output = self.controller < 0;
                ui.add(Slider::new(&mut self.depth, 0.0..=100.0).text(if pitch_output {
                    loc("Depth (cents)")
                } else {
                    loc("Depth (%)")
                }));
                ui.add_enabled_ui(pitch_output, |ui| {
                    ui.add(Slider::new(&mut self.rate, 4.0..=8.0).text("Rate (Hz)"));
                    ui.add(Slider::new(&mut self.phase, -1.0..=1.0).text("Phase (rad)"));
                });
                ui.add(Slider::new(&mut self.delay, 0.0..=1000.0).text("Delay (ms)"));
                ui.add(Slider::new(&mut self.fade, 10.0..=1000.0).text("Fade (ms)"));
                ui.add(Slider::new(&mut self.controller, -1..=119).text(loc("MIDI CC")))
                    .on_hover_text(loc(
                        "Use −1 for per-note pitch. Choose a CC for an instrument that responds to a vibrato depth controller.",
                    ));
                if pitch_output {
                    for (label, replace_bend) in [
                        ("Generate vibrato", false),
                        ("Replace bend with vibrato", true),
                    ] {
                        if ui.button(label).clicked() {
                            self.vibrato_message = None;
                            out.extend(groups.iter().map(|(&clip, notes)| {
                                Command::GenerateNoteVibrato {
                                    clip,
                                    notes: notes.clone(),
                                    depth_cents: self.depth,
                                    rate_hz: self.rate,
                                    phase: self.phase,
                                    delay_ms: self.delay,
                                    fade_ms: self.fade,
                                    replace_bend,
                                }
                            }));
                            ui.close();
                        }
                    }
                } else if ui.button(loc("Generate vibrato")).clicked() {
                    let cc = self.controller as u8;
                    let all_in_active = !selected.is_empty()
                        && selected
                            .iter()
                            .all(|note| note.clip.target.id == target.id);
                    if !all_in_active {
                        self.vibrato_message = Some(
                            loc("Choose an unused continuous CC and non-overlapping notes in the active clip.")
                                .into(),
                        );
                    } else {
                        let cmd = Command::GenerateNoteVibratoController {
                            clip: target.id,
                            notes: selected.iter().map(|note| note.id).collect(),
                            controller: cc,
                            depth_percent: self.depth,
                            delay_ms: self.delay,
                            fade_ms: self.fade,
                        };
                        match target
                            .session
                            .preview(target.session.stamp(), std::slice::from_ref(&cmd))
                        {
                            Ok(_) => {
                                self.vibrato_message = None;
                                out.push(cmd);
                                opened_cc = Some(u16::from(cc));
                                ui.close();
                            }
                            Err(err) => {
                                let msg = if err.to_string().contains("long enough")
                                    || err.to_string().contains("no eligible")
                                {
                                    loc("No eligible notes. Select a sustained, editable note with no existing bend.")
                                } else {
                                    loc("Choose an unused continuous CC and non-overlapping notes in the active clip.")
                                };
                                self.vibrato_message = Some(msg.into());
                            }
                        }
                    }
                }
                if let Some(message) = &self.vibrato_message {
                    ui.label(message);
                }
                ui.separator();
                let mut editable = selected.iter().filter(|note| note.data()["muted"] != true);
                if let Some(first) = editable.next() {
                    let output = ui.menu_button(loc("Bend output"), |ui| {
                        let controls = self.output.get_or_insert_with(|| {
                            BendOutput::from_route(target.session.note_bend_route(first.id))
                        });
                        if let Some(route) = controls.show(ui) {
                            out.extend(std::iter::once(first).chain(editable).map(|note| {
                                Command::SetNoteBendRoute {
                                    note: note.id,
                                    route,
                                }
                            }));
                            ui.close();
                        }
                    });
                    if output.inner.is_none() {
                        self.output = None;
                    }
                }
                let (mut active, mut bypassed) = (false, false);
                for &note in groups.values().flatten() {
                    match target.session.note_lilt_bypassed(note) {
                        Some(false) => active = true,
                        Some(true) => bypassed = true,
                        None => {}
                    }
                    if active && bypassed {
                        break;
                    }
                }
                if self.lilt.show(ui, clips, notes, active || bypassed) {
                    ui.close();
                }
                for (label, enabled, bypassed) in [
                    ("Bypass LILT", active, true),
                    ("Restore LILT", bypassed, false),
                ] {
                    if ui
                        .add_enabled(enabled, eframe::egui::Button::new(label))
                        .clicked()
                    {
                        self.lilt.cancel();
                        out.extend(groups.iter().map(|(&clip, notes)| {
                            Command::SetNoteLiltBypass {
                                clip,
                                notes: notes.clone(),
                                bypassed,
                            }
                        }));
                        ui.close();
                    }
                }
                if ui
                    .add_enabled(
                        active || bypassed,
                        eframe::egui::Button::new(loc("Remove LILT")),
                    )
                    .clicked()
                {
                    self.lilt.cancel();
                    out.extend(groups.iter().map(|(&clip, notes)| Command::RemoveNoteLilt {
                        clip,
                        notes: notes.clone(),
                    }));
                    ui.close();
                }
            });
        if menu.inner.is_none() {
            self.output = None;
            self.vibrato_message = None;
        }
        opened_cc
    }
}

struct BendOutput {
    mpe: bool,
    channel: u8,
    range: u8,
    mapped: bool,
    cc: u8,
}

impl BendOutput {
    fn from_route(route: Option<BendRoute>) -> Self {
        let channel = route.map_or(1, BendRoute::channel);
        let cc = route.and_then(BendRoute::controller);
        Self {
            mpe: channel == 0,
            channel: channel.max(1),
            range: route.map_or(2, BendRoute::range),
            mapped: cc.is_some(),
            cc: cc.unwrap_or(11),
        }
    }

    fn show(&mut self, ui: &mut Ui) -> Option<BendRoute> {
        if ui.checkbox(&mut self.mpe, loc("MPE members")).changed() {
            self.range = if self.mpe { 48 } else { 2 };
        }
        if self.mpe {
            ui.label(loc("One channel per note (2–16)"));
        } else {
            ui.add(Slider::new(&mut self.channel, 1..=16).text("Channel"));
        }
        ui.add(Slider::new(&mut self.range, 1..=96).text("Bend range (±st)"));
        ui.checkbox(&mut self.mapped, loc("Map bend to CC"));
        if self.mapped {
            ui.add(Slider::new(&mut self.cc, 1..=119).text("Controller"));
            if self.cc == 74 {
                ui.label(loc("CC74 replaces slide."));
            }
        }
        let route = BendRoute::new(
            if self.mpe { 0 } else { self.channel },
            self.range,
            self.mapped.then_some(self.cc),
        )?;
        if !route.selectable() {
            ui.label(loc("Choose a continuous controller."));
        }
        ui.add_enabled(
            route.selectable(),
            eframe::egui::Button::new(loc("Apply bend output")),
        )
        .clicked()
        .then_some(route)
    }
}
