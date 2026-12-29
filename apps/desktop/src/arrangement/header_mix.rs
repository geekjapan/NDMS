// SPDX-License-Identifier: AGPL-3.0-only
// The levels in a header and naming a track there follow Nota ArrangementView.cs at the pinned
// release (BuildTrackCard, SendRows, HeaderMeter and HeaderName).
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::mixer::compact::{self, Level};
use egui::text::{CCursor, CCursorRange};
use ndms_engine::MixerLevel;

/// Rows this tall add the sends (ArrangementView.Sends.cs:34).
const SENDS_HEIGHT: f32 = 127.5;
const GAP: f32 = 6.;
/// The meter with the space to either side.
pub(super) const METER_ROOM: f32 = 6. + compact::METER_WIDTH + 4.;

/// What the mixer shows this frame, read once for every header.
pub(super) struct HeaderMix<'a> {
    pub(super) values: Vec<[f64; 2]>,
    returns: Vec<(u8, &'a Track)>,
    levels: Option<&'a [Option<MixerLevel>]>,
    playing: bool,
}

impl<'a> HeaderMix<'a> {
    /// `levels` is None where the view draws its own level lines.
    pub(super) fn read(
        ui: &Ui,
        session: &ProjectSession,
        song: &'a Song,
        beat: f64,
        levels: Option<&'a [Option<MixerLevel>]>,
        playing: bool,
    ) -> Self {
        let tracks = crate::song::array(&session.document().manifest()["tracks"]);
        let mut returns: Vec<_> = song
            .tracks
            .iter()
            .filter(|track| track.kind == "Return")
            .filter_map(|track| {
                let bus = tracks.get(track.number - 1)?["returnIndex"].as_u64()?;
                Some((u8::try_from(bus).ok()?, track))
            })
            .collect();
        returns.sort_by_key(|&(bus, _)| bus);
        Self {
            values: compact::track_readings(ui, session, song, beat),
            returns,
            levels,
            playing,
        }
    }

    pub(super) fn meter(&self, ui: &mut Ui, header: Rect, session: &ProjectSession, track: &Track) {
        let Some(levels) = self.levels else { return };
        let inset = ((header.height() - 12.) / 2.).clamp(3., 6.);
        let right = header.right() - 4.;
        let rect = Rect::from_min_max(
            pos2(right - compact::METER_WIDTH, header.top() + inset),
            pos2(right, header.bottom() - inset),
        );
        compact::meter(
            ui,
            rect,
            session,
            Some(track.id),
            &format!("Arrangement {}", track.title),
            levels.get(track.number - 1).copied().flatten(),
            self.playing,
        );
    }

    /// Volume, then pan, along one line. Returns the room left for the input picker at its end.
    pub(super) fn levels(
        &self,
        ui: &mut Ui,
        line: Rect,
        session: &ProjectSession,
        track: &Track,
        with_picker: bool,
        commands: &mut Vec<Command>,
    ) -> Option<Rect> {
        const PICKER: [f32; 2] = [36., 66.];
        const BAR: f32 = 40.;
        const SQUEEZED: f32 = 20.;
        let room = line.width() - compact::PAN_WIDTH - GAP;
        let picker = with_picker
            .then(|| (room - GAP - BAR).clamp(PICKER[0], PICKER[1]))
            .filter(|picker| room - GAP - picker >= SQUEEZED);
        let bar = room - picker.map_or(0., |picker| picker + GAP);
        let [volume, pan] = self.values[track.number - 1];
        let mut left = line.left();
        if bar >= SQUEEZED {
            let rect = Rect::from_x_y_ranges(left..=left + bar, line.y_range());
            let name = format!("Arrangement volume {}", track.title);
            compact::show(
                ui,
                rect,
                session,
                Level::Volume(track.id),
                &name,
                volume,
                commands,
            );
            left += bar + GAP;
        }
        let knob = Rect::from_x_y_ranges(left..=left + compact::PAN_WIDTH, line.y_range());
        if knob.right() <= line.right() + 0.5 {
            let name = format!("Arrangement pan {}", track.title);
            compact::show(
                ui,
                knob,
                session,
                Level::Pan(track.id),
                &name,
                pan,
                commands,
            );
        }
        picker.map(|_| Rect::from_x_y_ranges(knob.right() + GAP..=line.right(), line.y_range()))
    }

    /// The sends to each return, two to a line, as far as the row reaches.
    pub(super) fn sends(
        &self,
        ui: &mut Ui,
        area: Rect,
        row_height: f32,
        session: &ProjectSession,
        track: &Track,
        route: &Value,
        commands: &mut Vec<Command>,
    ) {
        if row_height < SENDS_HEIGHT || track.kind == "Return" {
            return;
        }
        let cell = (area.width() - 10.) / 2.;
        for (at, &(bus, target)) in self.returns.iter().enumerate() {
            let top = area.top() + (at / 2) as f32 * (compact::BAR_HEIGHT + 2. + GAP);
            let left = area.left() + (at % 2) as f32 * (cell + 10.);
            if top + compact::BAR_HEIGHT > area.bottom() || cell < 40. {
                return;
            }
            let center = top + compact::BAR_HEIGHT / 2.;
            let letter = char::from(b'A' + bus);
            ui.painter().rect_filled(
                Rect::from_center_size(pos2(left + 3., center), vec2(6., 6.)),
                1.,
                track_color(target.color),
            );
            ui.painter().text(
                pos2(left + 10., center),
                Align2::LEFT_CENTER,
                letter,
                numeric(9.),
                themed(MUTED),
            );
            let bar = Rect::from_min_max(
                pos2(left + 20., top),
                pos2(left + cell, top + compact::BAR_HEIGHT),
            );
            let value = route["sends"][usize::from(bus)].as_f64().unwrap_or(0.);
            let name = format!(
                "Arrangement send {letter} from {} to {}",
                track.title, target.title
            );
            compact::show(
                ui,
                bar,
                session,
                Level::Send(track.id, bus),
                &name,
                value,
                commands,
            );
        }
    }
}

/// A track name being typed in its header.
pub(super) struct HeaderName {
    stamp: Stamp,
    track: TrackId,
    text: String,
    focus: bool,
}

impl Arrangement {
    pub(super) fn naming(&self, session: &ProjectSession, track: &Track) -> bool {
        self.header_name
            .as_ref()
            .is_some_and(|edit| edit.track == track.id && edit.stamp == session.stamp())
    }

    pub(super) fn name_in_header(&mut self, session: &ProjectSession, track: &Track) {
        self.header_name = Some(HeaderName {
            stamp: session.stamp(),
            track: track.id,
            text: track.title.clone(),
            focus: true,
        });
    }

    /// Enter names the track, and Shift+Enter its clips as well. Escape or a click elsewhere keeps
    /// the old name.
    pub(super) fn show_header_name(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        size: f32,
        session: &ProjectSession,
        track: &Track,
        commands: &mut Vec<Command>,
    ) {
        let Some(mut edit) = self.header_name.take() else {
            return;
        };
        let (enter, clips) =
            ui.input(|input| (input.key_pressed(egui::Key::Enter), input.modifiers.shift));
        let field = ui
            .push_id(("header-name", track.id), |ui| {
                ui.place(
                    rect,
                    egui::TextEdit::singleline(&mut edit.text)
                        .font(display(size))
                        .margin(egui::Margin::symmetric(2, 0))
                        .vertical_align(egui::Align::Center),
                )
            })
            .inner;
        field.widget_info(|| {
            let mut info = WidgetInfo::text_edit(true, "", edit.text.as_str(), "");
            info.label = Some(format!("Track name {}", track.title));
            info
        });
        if std::mem::take(&mut edit.focus) {
            field.request_focus();
            let mut state = egui::TextEdit::load_state(ui.ctx(), field.id).unwrap_or_default();
            let end = CCursor::new(edit.text.chars().count());
            state.cursor.set_char_range(Some(CCursorRange::one(end)));
            state.store(ui.ctx(), field.id);
        } else if !field.has_focus() {
            if field.lost_focus() && enter {
                let updated = edit.text;
                if updated != track.title {
                    commands.push(if updated.trim().is_empty() {
                        Command::ResetTrackName { track: track.id }
                    } else {
                        Command::RenameTrack {
                            track: track.id,
                            name: updated.clone(),
                        }
                    });
                }
                if clips {
                    let renamed = track.clips.iter().enumerate();
                    commands.extend(
                        renamed
                            .filter(|(_, clip)| clip.title != updated)
                            .filter_map(|(index, _)| {
                                Some(Command::SetClipName {
                                    clip: clip_id(session, track, index)?,
                                    name: updated.clone(),
                                })
                            }),
                    );
                }
            }
            return;
        }
        self.header_name = Some(edit);
    }
}
