// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use eframe::egui::{self, Button, Id, Ui};
use ndms_engine::RackControl;
use ndms_racks::{RackKind, RackReadback};
use ndms_session::{DeviceId, FactoryKitDestination, ProjectSession, RackEdit, Stamp, TrackId};

use super::{RackEditor, chain_limit, edit_name, scalar};
use crate::devices_editor::factory_kits::{self, Target};
use crate::devices_editor::racks::{ChainDetails, RackDetails, collapse_title};
use crate::devices_editor::window::{ChildOpen, DockControls};
use crate::theme::{
    self,
    menu::{self, Glyph},
};

pub(super) const FIRST_NOTE: u8 = 36;
const BANK_SIZE: u8 = 16;
const BANKS: [&str; 4] = ["C1", "C2", "C3", "C4"];
pub(super) const PAD_LIMIT: usize = BANKS.len() * BANK_SIZE as usize;
pub(super) const LAST_NOTE: u8 = FIRST_NOTE + PAD_LIMIT as u8 - 1;
const AUDITION: &str = "ndms.drum-rack-audition";

#[derive(Clone, Copy, Default, PartialEq)]
enum View {
    #[default]
    Pads,
    Mixer,
    Chain,
    Macro,
}

#[derive(Clone)]
struct Selection {
    view: View,
    bank: Option<u8>,
    pad: Option<(i32, usize)>,
    fold: bool,
    rename: bool,
    /// The name field has just been opened.
    rename_starts: bool,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            view: View::Pads,
            bank: Some(0),
            pad: None,
            fold: false,
            rename: false,
            rename_starts: false,
        }
    }
}

fn bank_of(note: i32) -> Option<u8> {
    (i32::from(FIRST_NOTE)..=i32::from(LAST_NOTE))
        .contains(&note)
        .then(|| (note as u8 - FIRST_NOTE) / BANK_SIZE)
}

fn bank_notes(bank: u8) -> std::ops::RangeInclusive<u8> {
    let start = FIRST_NOTE + bank * BANK_SIZE;
    start..=start + BANK_SIZE - 1
}

fn bank_entries(
    chains: &[ChainDetails],
    bank: Option<u8>,
) -> impl Iterator<Item = ((i32, usize), usize)> {
    let mut entries = chains
        .iter()
        .enumerate()
        .filter_map(|(index, chain)| {
            let note = chain.controls.trigger;
            (bank_of(note) == bank).then_some((note, index))
        })
        .collect::<Vec<_>>();
    entries.sort_unstable();
    let mut previous = None;
    let mut occurrence = 0;
    entries.into_iter().map(move |(note, index)| {
        occurrence = if previous == Some(note) {
            occurrence + 1
        } else {
            0
        };
        previous = Some(note);
        ((note, occurrence), index)
    })
}

pub(super) fn first_free(
    chains: &[ChainDetails],
    mut notes: std::ops::RangeInclusive<u8>,
) -> Option<u8> {
    notes.find(|&note| {
        !chains
            .iter()
            .any(|chain| chain.controls.trigger == i32::from(note))
    })
}

pub(in crate::devices_editor::racks) fn show(
    ui: &mut Ui,
    rack: &RackDetails,
    edit: &mut RackEditor<'_>,
    outer_chain: Option<usize>,
    dock: Option<DockControls>,
    open: &mut Option<ChildOpen>,
) {
    let readback = edit.readback(ui);
    let state_id =
        ui.make_persistent_id(("drum-rack", edit.stamp.generation, edit.rack, outer_chain));
    let mut selection = ui
        .data(|data| data.get_temp::<Selection>(state_id))
        .unwrap_or_default();
    let target = outer_chain.map_or(
        Target::TopLevel(FactoryKitDestination::Existing(edit.track)),
        |chain| Target::Nested {
            track: edit.track,
            rack: edit.rack,
            chain,
        },
    );
    if factory_kits::picker(ui, edit.stamp, target, rack.factory_kit_id) {
        selection.bank = Some(0);
        selection.pad = None;
        selection.rename = false;
    }
    ui.horizontal_wrapped(|ui| {
        for (view, label) in [
            (View::Pads, "Pads"),
            (View::Mixer, "Mixer"),
            (View::Chain, "Chain"),
            (View::Macro, "Macro"),
        ] {
            if ui.selectable_label(selection.view == view, label).clicked() {
                selection.view = view;
                selection.rename = false;
            }
        }
    });
    let has_other_notes = rack
        .chains
        .iter()
        .any(|chain| bank_of(chain.controls.trigger).is_none());
    if selection.bank.is_none() && !has_other_notes {
        selection.bank = Some(0);
        selection.pad = None;
    }
    if selection.view != View::Macro {
        ui.horizontal_wrapped(|ui| {
            for (bank, label) in BANKS
                .iter()
                .enumerate()
                .map(|(i, &name)| (Some(i as u8), name))
                .chain(has_other_notes.then_some((None, "Other notes")))
            {
                if ui.selectable_label(selection.bank == bank, label).clicked()
                    && selection.bank != bank
                {
                    selection.bank = bank;
                    selection.pad = None;
                    selection.rename = false;
                }
            }
            if selection.view == View::Pads && selection.bank.is_some() {
                ui.checkbox(&mut selection.fold, crate::settings::loc("Fold"));
            }
        });
    }
    if edit.outer_chain.is_none() {
        ui.horizontal_wrapped(|ui| {
            let held = edit.held(RackControl::Swing);
            scalar(ui, "Swing", rack.controls.swing, 0.0..=1.0, held, |swing| {
                edit.apply(RackEdit::SetKitTiming {
                    swing: Some(swing),
                    humanize: None,
                });
            });
            let held = edit.held(RackControl::Humanize);
            scalar(
                ui,
                "Humanize",
                rack.controls.humanize,
                0.0..=1.0,
                held,
                |humanize| {
                    edit.apply(RackEdit::SetKitTiming {
                        swing: None,
                        humanize: Some(humanize),
                    });
                },
            );
        });
    }
    let entries = bank_entries(&rack.chains, selection.bank).collect::<Vec<_>>();
    if selection.pad.is_some_and(|(note, occurrence)| {
        occurrence > 0 && !entries.iter().any(|&(key, _)| key == (note, occurrence))
    }) || selection.pad.is_none()
    {
        selection.pad = entries.first().map(|&(key, _)| key);
        selection.rename = false;
    }

    if selection.view == View::Macro {
        rack.controls.macros.show_slots(ui, edit, false);
    } else {
        if let Some(bank) = selection.bank {
            let free = selection
                .pad
                .and_then(|(note, _)| u8::try_from(note).ok())
                .filter(|note| !entries.iter().any(|&((n, _), _)| i32::from(*note) == n))
                .or_else(|| first_free(&rack.chains, bank_notes(bank)));
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::secondary(format!(
                    "{} / 16 loaded",
                    entries.iter().filter(|(key, _)| key.1 == 0).count()
                )));
                if ui
                    .add_enabled(
                        free.is_some() && rack.chains.len() < chain_limit(rack.controls.kind),
                        Button::new(loc("Add pad")),
                    )
                    .clicked()
                    && let Some(note) = free
                {
                    edit.apply(RackEdit::AddChain {
                        instrument_kind: None,
                    });
                    edit.apply(RackEdit::SetChainTrigger {
                        chain: rack.chains.len(),
                        note,
                    });
                    selection.pad = Some((i32::from(note), 0));
                }
            });
        }
        match selection.view {
            View::Pads => {
                if let Some(bank) = selection.bank {
                    pad_grid(ui, rack, &entries, bank, &mut selection, edit, readback);
                    if entries.iter().any(|(key, _)| key.1 > 0) {
                        ui.label(theme::secondary(loc(
                            "Use Mixer or Chain to select layered pads.",
                        )));
                    }
                } else {
                    pad_picker(ui, rack, &entries, &mut selection, edit);
                }
            }
            View::Mixer => {
                if entries.is_empty() {
                    ui.label(theme::secondary(loc("No pads in this bank.")));
                }
                for &(key, index) in &entries {
                    let chain = &rack.chains[index];
                    ui.push_id(key, |ui| {
                        let title = format!("{} · {}", chain.name, pad_note(key.0));
                        let button = ui.selectable_label(
                            selection.pad == Some(key),
                            collapse_title(ui, &title),
                        );
                        if button.clicked() || button.secondary_clicked() {
                            select(&mut selection, key);
                        }
                        pad_menu(button, &mut selection, key, index, chain, edit);
                        chain.controls.mix(ui, rack.controls.kind, index, edit);
                        ui.separator();
                    });
                }
            }
            View::Chain => {
                pad_picker(ui, rack, &entries, &mut selection, edit);
                if super::super::child_interaction::dragging_here(ui, edit) {
                    egui::ScrollArea::vertical()
                        .id_salt("drum-child-drop-targets")
                        .max_height(110.0)
                        .show(ui, |ui| {
                            for (key, index) in bank_entries(&rack.chains, None).chain(
                                (0..BANKS.len() as u8)
                                    .flat_map(|bank| bank_entries(&rack.chains, Some(bank))),
                            ) {
                                let chain = &rack.chains[index];
                                let name = format!("{} · {}", chain.name, pad_note(key.0));
                                let response = ui.add(Button::new(name).truncate());
                                if super::super::child_interaction::drop_on_chain(
                                    ui,
                                    &response,
                                    RackKind::Drum,
                                    chain,
                                    index,
                                    edit,
                                ) {
                                    selection.bank = bank_of(chain.controls.trigger);
                                    select(&mut selection, key);
                                }
                            }
                        });
                }
            }
            View::Macro => unreachable!(),
        }
        if selection.view != View::Mixer
            && let Some(&(key, index)) = entries.iter().find(|(key, _)| Some(*key) == selection.pad)
        {
            let chain = &rack.chains[index];
            ui.push_id(("pad-detail", key), |ui| {
                if selection.rename {
                    let start = std::mem::take(&mut selection.rename_starts);
                    let name = edit_name(ui, "Pad name", &chain.controls.name, edit.stamp, start);
                    let done = ui.input(|input| {
                        input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Escape)
                    });
                    if ui.button("Cancel rename").clicked() || done || name.is_some() {
                        selection.rename = false;
                    }
                    if let Some(name) = name {
                        edit.apply(RackEdit::SetChainName { chain: index, name });
                    }
                }
                if selection.view == View::Pads {
                    ui.add(egui::Label::new(egui::RichText::new(&chain.name).strong()).truncate());
                    if let Some(peaks) = &chain.drum_wave {
                        let position = readback.and_then(|rack| rack.sampler_position(index));
                        // RackCardView.Drum.cs:575,599
                        let hue = theme::color(theme::TRACKS[index % 8]);
                        show_wave(ui, peaks, position, hue);
                    }
                    chain.controls.mix(ui, rack.controls.kind, index, edit);
                    chain.controls.pad_controls(ui, index, edit);
                    if ui.button(crate::settings::loc("Open chain")).clicked() {
                        selection.view = View::Chain;
                    }
                } else {
                    chain.controls.show(
                        ui,
                        rack.controls.kind,
                        &chain.name,
                        index,
                        &rack.chains,
                        edit,
                    );
                    rack.show_children(ui, index, edit, outer_chain, dock, open);
                }
            });
        }
    }

    rack.controls.settings(ui, edit);
    ui.data_mut(|data| data.insert_temp(state_id, selection));
}

fn pad_note(note: i32) -> String {
    u8::try_from(note)
        .ok()
        .filter(|&note| note < 128)
        .map_or_else(|| "Unassigned".into(), crate::editor::note_name)
}

fn select(selection: &mut Selection, key: (i32, usize)) {
    if selection.pad != Some(key) {
        selection.pad = Some(key);
        selection.rename = false;
    }
}

fn pad_picker(
    ui: &mut Ui,
    rack: &RackDetails,
    entries: &[((i32, usize), usize)],
    selection: &mut Selection,
    edit: &mut RackEditor<'_>,
) {
    let selected = entries.iter().find(|(key, _)| Some(*key) == selection.pad);
    let selected_text = selected.map_or_else(
        || "Select pad".to_owned(),
        |&(_, index)| rack.chains[index].name.clone(),
    );
    ui.horizontal(|ui| {
        let label = ui.label(crate::settings::loc("Pad"));
        let width = (ui.available_width() - 2.0 * ui.spacing().button_padding.x).clamp(1.0, 220.0);
        egui::ComboBox::from_id_salt("drum-chain-pad")
            .selected_text(selected_text)
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                for &(key, index) in entries {
                    let chain = &rack.chains[index];
                    ui.push_id(key, |ui| {
                        let button = ui.selectable_label(
                            selection.pad == Some(key),
                            collapse_title(ui, &chain.name),
                        );
                        if button.clicked() {
                            select(selection, key);
                        }
                        pad_menu(button, selection, key, index, chain, edit);
                    });
                }
            })
            .response
            .labelled_by(label.id);
    });
}

fn pad_grid(
    ui: &mut Ui,
    rack: &RackDetails,
    entries: &[((i32, usize), usize)],
    bank: u8,
    selection: &mut Selection,
    edit: &mut RackEditor<'_>,
    readback: Option<&RackReadback>,
) {
    let slots = bank_notes(bank)
        .filter_map(|note| {
            let key = (i32::from(note), 0);
            let chain = entries
                .iter()
                .find_map(|&(k, index)| (k == key).then_some(index));
            (!selection.fold || chain.is_some()).then_some((key, chain))
        })
        .collect::<Vec<_>>();
    if slots.is_empty() {
        ui.label(theme::secondary("No pads in this bank."));
        return;
    }
    let spacing = ui.spacing().item_spacing.x;
    let width = ((ui.available_width().min(520.0) - 3.0 * spacing) / 4.0).max(1.0);
    for row in slots.chunks(4).rev() {
        ui.horizontal(|ui| {
            for &(key, chain) in row {
                let pitch = key.0 as u8;
                ui.push_id(key, |ui| {
                    let note = pad_note(key.0);
                    let label =
                        chain.map_or_else(|| note.clone(), |index| rack.chains[index].name.clone());
                    let mut button =
                        Button::selectable(selection.pad == Some(key), &label).truncate();
                    if let Some(index) = chain
                        && readback
                            .and_then(|readback| readback.chain_level(index))
                            .is_some_and(|level| level > 0.02)
                    {
                        // RackCardView.Drum.cs:265,874-875
                        let hue = theme::color(theme::TRACKS[index % 8]);
                        button = button.fill(hue.gamma_multiply_u8(0x38));
                    }
                    let response = ui
                        .add_sized([width, 30.0], button)
                        .on_hover_text(match chain {
                            Some(_) => format!("{label} · {note} · MIDI {pitch}"),
                            None => format!("{note} · MIDI {pitch} · Empty"),
                        });
                    if chain.is_some() || rack.chains.len() < chain_limit(rack.controls.kind) {
                        let placement = chain.map_or(
                            super::RackPlacement::NewChain { pad: Some(pitch) },
                            super::RackPlacement::Chain,
                        );
                        edit.browser_drop(ui, response.rect, rack.controls.kind, placement);
                        if crate::browser::device_drop::unfrozen_track_node(
                            edit.session,
                            edit.track,
                        )
                        .is_some()
                        {
                            let target = match edit.outer_chain {
                                Some(outer_chain) => {
                                    ndms_session::PreparedSampleTarget::NestedDrumPad {
                                        rack: edit.rack,
                                        outer_chain,
                                        note: pitch,
                                    }
                                }
                                None => ndms_session::PreparedSampleTarget::RackInsert {
                                    rack: edit.rack,
                                    drum_pad: Some(pitch),
                                },
                            };
                            if let Some(note) = crate::card_actions::rack_sample::drop_on(
                                ui,
                                response.rect,
                                edit.stamp,
                                target,
                                pitch,
                            ) {
                                select(selection, (i32::from(note), 0));
                            }
                        }
                    }
                    if response.clicked() {
                        response.request_focus();
                    }
                    if response.clicked() || response.secondary_clicked() {
                        select(selection, key);
                    }
                    if let Some(index) = chain {
                        let chain = &rack.chains[index];
                        if chain.controls.has_instrument {
                            hold_audition(ui, &response, edit, pitch);
                        }
                        pad_menu(response, selection, key, index, chain, edit);
                    }
                });
            }
        });
    }
}

fn pad_menu(
    response: egui::Response,
    selection: &mut Selection,
    key: (i32, usize),
    index: usize,
    chain: &ChainDetails,
    edit: &mut RackEditor<'_>,
) {
    response.context_menu(|ui| {
        menu::header(ui, &chain.name, None, "Pad");
        if menu::item(ui, Glyph::Edit, "Rename pad", true, "") {
            select(selection, key);
            if selection.view == View::Mixer {
                selection.view = View::Pads;
            }
            selection.rename = true;
            selection.rename_starts = true;
            ui.close();
        }
        ui.menu_button(crate::settings::loc("Choke group"), |ui| {
            for group in 0..=8_u8 {
                if ui
                    .selectable_label(
                        chain.controls.choke == i32::from(group),
                        if group == 0 {
                            "Off".to_string()
                        } else {
                            group.to_string()
                        },
                    )
                    .clicked()
                {
                    edit.apply(RackEdit::SetChainPad {
                        chain: index,
                        choke: Some(group),
                        tune: None,
                        decay: None,
                    });
                    ui.close();
                }
            }
        });
        if menu::item(
            ui,
            Glyph::Arrow,
            crate::settings::loc("Open chain"),
            true,
            "",
        ) {
            select(selection, key);
            selection.view = View::Chain;
        }
        ui.separator();
        if menu::danger(ui, crate::settings::loc("Remove pad"), true) {
            edit.remove(chain.name.clone(), RackEdit::RemoveChain { chain: index });
        }
    });
}

#[derive(Clone, Copy)]
struct Audition {
    frame: u64,
    stamp: Stamp,
    track: TrackId,
    rack: DeviceId,
    pitch: u8,
}

fn hold_audition(ui: &Ui, response: &egui::Response, edit: &RackEditor<'_>, pitch: u8) {
    if !response.enabled() {
        return;
    }
    let key = response.id.with(("held-pad", ui.ctx().viewport_id()));
    let has_focus = response.has_focus() && !egui::Popup::is_any_open(ui.ctx());
    let (starts, held) = ui.input(|input| {
        let active = input.focused
            && !input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::WindowFocused(false)));
        let pointer_held = input.pointer.primary_down()
            && response.is_pointer_button_down_on()
            && !input.events.contains(&egui::Event::PointerGone);
        let key_held = has_focus && input.key_down(egui::Key::Enter);
        let key_started = key_held
            && input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Enter,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                        ..
                    }
                )
            });
        let started = (pointer_held && input.pointer.primary_pressed()) || key_started;
        (started, active && (pointer_held || key_held))
    });
    // A detached window is drawn inside the root frame, which is where the note is taken.
    let frame = ui.ctx().cumulative_frame_nr_for(egui::ViewportId::ROOT);
    ui.data_mut(|data| {
        let continued = data
            .get_temp::<(Stamp, u64)>(key)
            .is_some_and(|(stamp, last_frame)| {
                stamp == edit.stamp && frame.saturating_sub(last_frame) <= 1
            });
        if held && (starts || continued) {
            data.insert_temp(key, (edit.stamp, frame));
            data.insert_temp(
                Id::new(AUDITION),
                Audition {
                    frame,
                    stamp: edit.stamp,
                    track: edit.track,
                    rack: edit.rack,
                    pitch,
                },
            );
        } else {
            data.remove::<(Stamp, u64)>(key);
        }
    });
}

pub(crate) fn take_audition(ctx: &egui::Context, session: &ProjectSession) -> Option<(usize, u8)> {
    let audition = ctx.data_mut(|data| {
        let key = Id::new(AUDITION);
        let audition = data.get_temp::<Audition>(key);
        data.remove::<Audition>(key);
        audition
    })?;
    if audition.frame != ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT)
        || audition.stamp != session.stamp()
        || session.device_id(audition.track, ndms_session::DeviceKind::Instrument, 0)
            != Some(audition.rack)
    {
        return None;
    }
    Some((session.track_index(audition.track)?, audition.pitch))
}

pub(in crate::devices_editor::racks) fn wave_peaks(
    sample: &ndms_racks::EmbeddedSample,
) -> Option<Vec<[f32; 2]>> {
    let channels = usize::try_from(sample.channels)
        .ok()
        .filter(|&count| count > 0)?;
    let frames = sample.samples.len() / channels;
    if frames == 0 {
        return None;
    }
    let samples_per_peak = frames.div_ceil(96) * channels;
    Some(
        sample
            .samples
            .chunks(samples_per_peak)
            .map(|chunk| {
                chunk
                    .iter()
                    .copied()
                    .fold([0.0_f32; 2], |[low, high], value| {
                        [low.min(value), high.max(value)]
                    })
            })
            .collect(),
    )
}

fn show_wave(ui: &mut Ui, peaks: &[[f32; 2]], position: Option<f32>, hue: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().min(520.0), 42.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, theme::role("Groove"));
    for (index, &[low, high]) in peaks.iter().enumerate() {
        let x = rect.left() + rect.width() * (index as f32 + 0.5) / peaks.len() as f32;
        let y = |amplitude: f32| rect.center().y - amplitude.clamp(-1.0, 1.0) * rect.height() * 0.5;
        painter.line_segment(
            [egui::pos2(x, y(low)), egui::pos2(x, y(high))],
            egui::Stroke::new(1.0, hue),
        );
    }
    if let Some(position) = position.filter(|position| (0.0..=1.0).contains(position)) {
        painter.vline(
            rect.left() + position * rect.width(),
            rect.y_range(),
            egui::Stroke::new(1.0, theme::role("AccentBright")),
        );
    }
}
