// SPDX-License-Identifier: AGPL-3.0-only
// Clip names, loop settings and linked groups follow Nota ArrangementView.LaneControl.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::Language;
use crate::theme::menu;
use egui::text::{CCursor, CCursorRange};

/// The small popup a clip menu command leaves open at the pointer.
pub(super) struct ClipPopup {
    stamp: Stamp,
    clip: ClipId,
    at: Pos2,
    focus: bool,
    form: Form,
}

enum Form {
    Name(String),
    Loop {
        /// Source start, source end, offset and repeats, as typed.
        fields: [String; 4],
        error: Option<&'static str>,
    },
}

const LOOP_FIELDS: [&str; 4] = [
    "Source start (beats)",
    "Source end (beats)",
    "Offset (beats)",
    "Repeat count",
];

/// Whether a loop plays more than one stretch of its source (HasMultipleLoopOccurrences).
pub(super) fn repeats(region: ClipLoop, length: f64) -> bool {
    let period = region.end - region.begin;
    period > 0. && length > period - region.offset.rem_euclid(period)
}

fn select_all(ctx: &egui::Context, response: &egui::Response, text: &str) {
    response.request_focus();
    if let Some(mut state) = egui::TextEdit::load_state(ctx, response.id) {
        state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(0),
            CCursor::new(text.chars().count()),
        )));
        state.store(ctx, response.id);
    }
}

/// Nota's setArrangementClipLoop: the region and the length in one step. A clip that would grow
/// over the start of another one on its track is refused.
fn loop_commands(target: &ClipTarget<'_>, region: ClipLoop, duration: f64) -> Option<Vec<Command>> {
    let clip = target.clip;
    let length = clip.end - clip.start;
    if !(duration > 0. && (clip.start + duration).is_finite()) {
        return None;
    }
    let taken = clip.start + length..clip.start + duration;
    if target
        .track
        .clips
        .iter()
        .enumerate()
        .any(|(index, other)| index != target.index && taken.contains(&other.start))
    {
        return None;
    }
    let mut commands = vec![Command::SetClipLoop {
        clip: target.id,
        loop_region: Some(ClipLoop {
            duration: Some(duration),
            ..region
        }),
    }];
    if matches!(clip.content, ClipContent::Midi(_)) && duration != length {
        commands.push(Command::ResizeMidiClip {
            clip: target.id,
            length_beats: duration,
        });
    }
    Some(commands)
}

impl Arrangement {
    /// Rename, the first command of a clip's menu.
    pub(super) fn rename_item(
        &mut self,
        ui: &mut Ui,
        stamp: Stamp,
        target: &ClipTarget<'_>,
        language: Language,
    ) {
        if menu::item(ui, Glyph::Edit, language.text("Rename"), true, "") {
            self.open_popup(ui, stamp, target.id, Form::Name(target.clip.title.clone()));
        }
    }

    fn open_popup(&mut self, ui: &Ui, stamp: Stamp, clip: ClipId, form: Form) {
        let at = ui
            .input(|input| input.pointer.interact_pos())
            .unwrap_or_else(|| ui.min_rect().left_top());
        self.clip_popup = Some(ClipPopup {
            stamp,
            clip,
            at,
            focus: true,
            form,
        });
    }

    /// The loop and linked-source commands of a clip's menu.
    pub(super) fn loop_items(
        &mut self,
        ui: &mut Ui,
        (session, song): (&ProjectSession, &Song),
        target: &ClipTarget<'_>,
        language: Language,
        commands: &mut Vec<Command>,
    ) {
        let clip = target.clip;
        let id = target.id;
        let length = clip.end - clip.start;
        let authored = clip_document(session, target.track, target.index);
        let region = midi_loop(authored);
        let item =
            |ui: &mut Ui, glyph, label| menu::item(ui, glyph, language.text(label), true, "");
        if item(ui, Glyph::Cycle, "Loop settings…") {
            let region = region.unwrap_or(ClipLoop {
                begin: 0.,
                end: length,
                offset: 0.,
                duration: None,
            });
            let fields = [region.begin, region.end, region.offset].map(|value| value.to_string());
            let [begin, end, offset] = fields;
            let form = Form::Loop {
                fields: [begin, end, offset, String::new()],
                error: None,
            };
            self.open_popup(ui, session.stamp(), id, form);
        }
        if let Some(region) = region.filter(|region| region.offset != 0.)
            && item(ui, Glyph::Cycle, "Reset loop offset")
        {
            commands.extend(
                loop_commands(
                    target,
                    ClipLoop {
                        offset: 0.,
                        ..region
                    },
                    length,
                )
                .unwrap_or_default(),
            );
        }
        if region.is_none()
            && let Some(range) = &self.time_range
        {
            let begin = (range.beats[0] - clip.start).max(0.);
            let end = (range.beats[1] - clip.start).min(length);
            if end > begin && item(ui, Glyph::Cycle, "Loop from time range") {
                let region = ClipLoop {
                    begin,
                    end,
                    offset: 0.,
                    duration: None,
                };
                commands.extend(loop_commands(target, region, length).unwrap_or_default());
            }
        }
        if region.is_some_and(|region| repeats(region, length))
            && item(ui, Glyph::ChainLink, "Make this repeat unique")
        {
            let at_beat = self.paste_cursor.clamp(clip.start, clip.end.next_down());
            self.pending_unique = Some((target.track.id, at_beat, length, session.stamp()));
            commands.push(match clip.content {
                ClipContent::Midi(_) => Command::MakeMidiLoopOccurrenceUnique { clip: id, at_beat },
                ClipContent::Audio { .. } => {
                    Command::MakeAudioLoopOccurrenceUnique { clip: id, at_beat }
                }
            });
        }
        let Some(source) = authored["clipSourceId"].as_u64().filter(|&id| id != 0) else {
            return;
        };
        let linked = || {
            song.tracks.iter().flat_map(move |track| {
                (0..track.clips.len()).filter_map(move |index| {
                    let authored = clip_document(session, track, index);
                    (authored["clipSourceId"].as_u64() == Some(source))
                        .then(|| Some((track.id, index, clip_id(session, track, index)?)))
                        .flatten()
                })
            })
        };
        if item(ui, Glyph::ChainLink, "Select linked clips") {
            self.select_placed(linked(), true);
        }
        if item(ui, Glyph::ChainLink, "Make linked clips unique") {
            commands.extend(linked().map(|(_, _, clip)| Command::MakeClipUnique { clip }));
        }
        if item(ui, Glyph::ChainLink, "Make unique") {
            commands.push(Command::MakeClipUnique { clip: id });
        }
    }

    pub(super) fn show_clip_popup(
        &mut self,
        ui: &Ui,
        session: &ProjectSession,
        song: &Song,
        language: Language,
        commands: &mut Vec<Command>,
    ) {
        let Some(mut popup) = self.clip_popup.take() else {
            return;
        };
        if popup.stamp != session.stamp()
            || ui.input(|input| {
                !input.focused
                    || input.key_pressed(egui::Key::Escape)
                    || input.events.contains(&egui::Event::WindowFocused(false))
            })
        {
            return;
        }
        let Some((track, index)) = find_clip(session, song, popup.clip) else {
            return;
        };
        let target = ClipTarget {
            id: popup.clip,
            track,
            index,
            clip: &track.clips[index],
            partner: false,
        };
        let mut open = true;
        let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
        egui::Popup::new(
            ui.id().with("clip-popup"),
            ui.ctx().clone(),
            popup.at,
            ui.layer_id(),
        )
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let edited = popup.show(ui, &target, language, enter);
            if let Some(edits) = edited {
                commands.extend(edits);
                ui.close();
            }
        });
        if open {
            self.clip_popup = Some(popup);
        }
    }
}

impl ClipPopup {
    fn show(
        &mut self,
        ui: &mut Ui,
        target: &ClipTarget<'_>,
        language: Language,
        enter: bool,
    ) -> Option<Vec<Command>> {
        let tr = |text| language.text(text);
        let mut focus = std::mem::take(&mut self.focus);
        let mut field = |ui: &mut Ui, text: &mut String, label: &str, hint: &str| {
            let response = text_edit(
                ui,
                egui::TextEdit::singleline(text)
                    .hint_text(hint)
                    .desired_width(170.),
            );
            response.widget_info(|| {
                let mut info = WidgetInfo::text_edit(true, "", text.as_str(), hint);
                info.label = Some(label.to_owned());
                info
            });
            if std::mem::take(&mut focus) {
                select_all(ui.ctx(), &response, text);
            }
            response.has_focus() || response.lost_focus()
        };
        match &mut self.form {
            Form::Name(name) => {
                let typing = field(ui, name, tr("Clip name"), "");
                (enter && typing).then(|| {
                    let renamed = target.clip.title != *name;
                    let rename = || Command::SetClipName {
                        clip: self.clip,
                        name: name.clone(),
                    };
                    renamed.then(rename).into_iter().collect()
                })
            }
            Form::Loop { fields, error } => {
                let mut typing = false;
                for (index, (text, label)) in fields.iter_mut().zip(LOOP_FIELDS).enumerate() {
                    ui.label(tr(label));
                    let hint = if index == 3 { tr("Keep length") } else { "" };
                    typing |= field(ui, text, tr(label), hint);
                }
                if let Some(error) = error {
                    ui.colored_label(themed(WARNING), tr(error));
                }
                let apply = ui
                    .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(primary_button(tr("Apply"))).clicked()
                    })
                    .inner;
                if !(apply || enter && typing) {
                    return None;
                }
                let applied = parse_loop(fields, target.clip.end - target.clip.start)
                    .ok_or("Enter a start before the end and a whole number of repeats.")
                    .and_then(|(region, duration)| {
                        loop_commands(target, region, duration)
                            .ok_or("The loop does not fit before the next clip.")
                    });
                match applied {
                    Ok(commands) => Some(commands),
                    Err(message) => {
                        *error = Some(message);
                        None
                    }
                }
            }
        }
    }
}

fn parse_loop(fields: &[String; 4], length: f64) -> Option<(ClipLoop, f64)> {
    let [begin, end, offset, repeats] = fields.each_ref().map(|text| text.trim());
    let read = |text: &str| text.parse::<f64>().ok().filter(|value| value.is_finite());
    let (begin, end, offset) = (read(begin)?, read(end)?, read(offset)?);
    if begin < 0. || end <= begin {
        return None;
    }
    let duration = if repeats.is_empty() {
        length
    } else {
        (end - begin) * f64::from(repeats.parse::<i32>().ok().filter(|&count| count > 0)?)
    };
    let region = ClipLoop {
        begin,
        end,
        offset,
        duration: None,
    };
    Some((region, duration))
}
