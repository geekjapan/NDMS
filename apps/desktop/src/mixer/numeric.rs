// SPDX-License-Identifier: AGPL-3.0-only
// Typed mixer values follow Nota's Controls/ValueEntry.cs and Controls/ValueText.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;

#[derive(Clone, Copy)]
pub(crate) enum Scale {
    Gain,
    Pan,
    /// A pad's pan, which Nota counts to 50 on each side.
    PadPan,
    /// A pad's decay: 20 ms to 2 s, and no decay at the top.
    PadDecay,
    Send,
    /// A MIDI note by name, where C4 is 60.
    Note,
}

impl Scale {
    pub(crate) fn format(self, value: f64) -> String {
        match self {
            Self::Gain if value <= 0.001 => "−∞ dB".into(),
            Self::Gain => {
                let text = format!("{:+.1} dB", 20.0 * value.log10());
                // Nothing to add or take away has no sign (NotaNum.cs 52).
                match text.as_str() {
                    "+0.0 dB" | "-0.0 dB" => "0.0 dB".into(),
                    _ => text.replace('-', "−"),
                }
            }
            Self::PadDecay if value >= 0.999 => "hold".into(),
            Self::PadDecay => time_text(0.02 * 100.0_f64.powf(value)),
            Self::Pan | Self::PadPan => {
                let full = if matches!(self, Self::Pan) {
                    100.0
                } else {
                    50.0
                };
                let amount = (full * value.abs()).round();
                if amount == 0.0 {
                    "C".into()
                } else {
                    format!("{amount:.0}{}", if value < 0.0 { 'L' } else { 'R' })
                }
            }
            Self::Send => format!("{:.0}%", value * 100.0),
            Self::Note => {
                let note = value.round() as i32;
                let name = NOTES[note.rem_euclid(12) as usize];
                format!("{name}{}", note.div_euclid(12) - 1)
            }
        }
    }

    /// How far a drag moves the value for each point, and the digits it keeps.
    pub(super) fn step(self) -> (f64, usize) {
        match self {
            Self::Note => (0.25, 0),
            _ => (0.01, 3),
        }
    }

    pub(crate) fn parse(self, text: &str, max: f64) -> Option<f64> {
        match self {
            Self::Gain => parse_gain(text, max, -60.0),
            Self::Pan => parse_pan(text, 100.0),
            Self::PadPan => Some((2.0 * parse_pan(text, 100.0)?).clamp(-1.0, 1.0)),
            Self::PadDecay => {
                let text = clean(text);
                if text == "hold" {
                    return Some(1.0);
                }
                // A bare number is in the unit that it fits.
                let seconds = match quantity(&text) {
                    Some(seconds) if (0.02..=2.0).contains(&seconds) => seconds,
                    Some(milliseconds) => milliseconds / 1000.0,
                    None => parse_parameter_quantity(&text, "s")?,
                };
                Some((seconds.max(0.02) / 0.02).log(100.0).min(1.0))
            }
            Self::Send => {
                let text = clean(text);
                let text = text.strip_prefix("send ").unwrap_or(&text).trim();
                let amount = text.strip_suffix('%').unwrap_or(text);
                Some(quantity(amount)? / 100.0)
            }
            Self::Note => parse_note(text),
        }
    }
}

pub(crate) const NOTES: [&str; 12] = [
    "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
];

/// A name with its octave, such as F#3 or Bb-1, or the number of the note.
fn parse_note(text: &str) -> Option<f64> {
    let text = clean(text);
    let Some(letter) = text.chars().next().filter(char::is_ascii_alphabetic) else {
        return quantity(&text);
    };
    let natural = [0, 2, 4, 5, 7, 9, 11]["cdefgab".find(letter)?];
    let rest = &text[1..];
    let (shift, octave) = if let Some(octave) = rest.strip_prefix(['#', '♯']) {
        (1, octave)
    } else if let Some(octave) = rest.strip_prefix(['b', '♭']) {
        (-1, octave)
    } else {
        (0, rest)
    };
    let octave: i32 = octave.trim().parse().ok()?;
    let note = octave.checked_add(1)?.checked_mul(12)? + natural + shift;
    Some(f64::from(note))
}

/// NotaNum.cs 80-81.
fn time_text(seconds: f64) -> String {
    if seconds < 0.9995 {
        format!("{:.0} ms", seconds * 1000.0)
    } else {
        format!("{seconds:.2} s")
    }
}

fn clean(text: &str) -> String {
    text.trim()
        .replace('−', "-")
        .replace('±', "")
        .replace(',', ".")
        .to_ascii_lowercase()
}

fn quantity(text: &str) -> Option<f64> {
    fn finite(text: &str) -> Option<f64> {
        let value = text.trim().parse::<f64>().ok()?;
        value.is_finite().then_some(value)
    }
    let value = if let Some((numerator, denominator)) = text.split_once('/') {
        finite(numerator)? / finite(denominator)?
    } else {
        finite(text)?
    };
    value.is_finite().then_some(value)
}

pub(crate) fn parse_parameter_quantity(text: &str, unit: &str) -> Option<f64> {
    if unit == "balance" {
        return Some(parse_pan(text, 100.0)? * 100.0);
    }
    let text = clean(text);
    let suffixes: &[(&str, f64)] = match unit {
        "ms" => &[
            ("ms", 1.0),
            ("µs", 0.001),
            ("μs", 0.001),
            ("us", 0.001),
            ("s", 1000.0),
        ],
        "s" => &[
            ("ms", 0.001),
            ("µs", 0.000001),
            ("μs", 0.000001),
            ("us", 0.000001),
            ("s", 1.0),
        ],
        "hz" => &[("khz", 1000.0), ("hz", 1.0), ("k", 1000.0)],
        "ratio" => &[(":1", 1.0), ("∶1", 1.0)],
        "" | "/16" => &[],
        _ => &[(unit, 1.0)],
    };
    // The part of a bar, as in 1/8. The value is in quarter notes.
    if unit == "note" {
        let bars = text.trim_end_matches("bars").trim_end_matches("bar");
        return quantity(bars.trim()).map(|bars| bars * 4.0);
    }
    let (text, multiplier) = suffixes
        .iter()
        .find_map(|&(suffix, multiplier)| Some((text.strip_suffix(suffix)?, multiplier)))
        .unwrap_or((&text, 1.0));
    let multiplier = if unit == "/16" && text.contains('/') {
        16.0
    } else {
        multiplier
    };
    let value = quantity(text)? * multiplier;
    value.is_finite().then_some(value)
}

pub(crate) fn parse_gain(text: &str, max: f64, floor: f64) -> Option<f64> {
    let text = clean(text);
    let text = ["gain ", "volume ", "out "]
        .into_iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(&text)
        .trim();
    if let Some(linear) = text.strip_suffix('×') {
        return Some(quantity(linear)?.clamp(0.0, max));
    }
    let text = text.strip_suffix("db").unwrap_or(text).trim();
    if matches!(text, "-inf" | "-∞") {
        return Some(0.0);
    }
    let db = quantity(text)?;
    Some(if db <= floor {
        0.0
    } else {
        10.0_f64.powf(db / 20.0).min(max)
    })
}

pub(crate) fn parse_pan(text: &str, bare_scale: f64) -> Option<f64> {
    parse_pan_on(text, bare_scale, 100.0)
}

/// `side_scale` is what a full side reads: 100 in the mixer, 50 on the small pan knob.
pub(super) fn parse_pan_on(text: &str, bare_scale: f64, side_scale: f64) -> Option<f64> {
    let text = clean(text);
    let text = text.strip_prefix("pan ").unwrap_or(&text).trim();
    let value = if text == "c" {
        0.0
    } else if let Some(amount) = text.strip_prefix('l').or_else(|| text.strip_suffix('l')) {
        -quantity(amount)?.abs() / side_scale
    } else if let Some(amount) = text.strip_prefix('r').or_else(|| text.strip_suffix('r')) {
        quantity(amount)? / side_scale
    } else if let Some(amount) = text.strip_suffix('%') {
        quantity(amount)? / 100.0
    } else {
        quantity(text)? / bare_scale
    };
    Some(value.clamp(-1.0, 1.0))
}

/// The arrow keys and assistive actions a focused rail received: steps of 0.01, or one set value.
pub(super) fn keyboard_steps(ui: &Ui, response: &egui::Response) -> (f64, Option<f64>) {
    use egui::accesskit::{Action, ActionData};
    let focused = response.has_focus();
    if focused {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });
    }
    ui.input(|input| {
        let mut up = input.num_accesskit_action_requests(response.id, Action::Increment);
        let mut down = input.num_accesskit_action_requests(response.id, Action::Decrement);
        if focused {
            up += input.num_presses(egui::Key::ArrowRight) + input.num_presses(egui::Key::ArrowUp);
            down +=
                input.num_presses(egui::Key::ArrowLeft) + input.num_presses(egui::Key::ArrowDown);
        }
        let typed = input
            .accesskit_action_requests(response.id, Action::SetValue)
            .filter_map(|request| match request.data {
                Some(ActionData::NumericValue(value)) if value.is_finite() => Some(value),
                _ => None,
            })
            .last();
        (up as f64 - down as f64, typed)
    })
}

/// Tell assistive tools the range and steps [`keyboard_steps`] answers to.
pub(super) fn describe_steps(
    ui: &Ui,
    response: &egui::Response,
    value: f64,
    [low, high]: [f64; 2],
) {
    use egui::accesskit::Action;
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_min_numeric_value(low);
        node.set_max_numeric_value(high);
        node.set_numeric_value_step(0.01);
        node.add_action(Action::SetValue);
        if value < high {
            node.add_action(Action::Increment);
        }
        if value > low {
            node.add_action(Action::Decrement);
        }
    });
}

const FIELDS: &str = "mixer-numeric-fields";
const NEXT_FIELD: &str = "mixer-numeric-next";

pub(super) fn begin(ui: &Ui, stamp: Stamp) {
    let (fields, next) = ui.data_mut(|data| {
        (
            data.remove_temp::<Vec<(Id, egui::LayerId)>>(Id::new(FIELDS)),
            data.remove_temp::<Option<(Stamp, Id)>>(Id::new(NEXT_FIELD))
                .flatten(),
        )
    });
    if let Some((_, id)) = next.filter(|(owner, _)| owner.generation == stamp.generation) {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    let Some(fields) = fields else { return };
    let Some((active, layer)) = fields
        .iter()
        .find(|(id, _)| ui.memory(|memory| memory.had_focus_last_frame(*id)))
        .copied()
    else {
        return;
    };
    let direction = ui.input_mut(|input| {
        if input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab) {
            Some(-1)
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Tab) {
            Some(1)
        } else {
            None
        }
    });
    if let Some(direction) = direction {
        let fields: Vec<_> = fields
            .into_iter()
            .filter(|(_, other)| *other == layer)
            .collect();
        let index = fields.iter().position(|(id, _)| *id == active).unwrap() as isize;
        let next = (index + direction).rem_euclid(fields.len() as isize) as usize;
        ui.memory_mut(|memory| memory.surrender_focus(active));
        ui.data_mut(|data| data.insert_temp(Id::new(NEXT_FIELD), Some((stamp, fields[next].0))));
        ui.ctx().request_repaint();
    }
}

type Fields = Vec<(Id, egui::LayerId)>;
type NextField = Option<(Stamp, Id)>;

/// Draws value fields that Tab goes round on their own, apart from the fields of the mixer.
pub(super) fn apart<R>(ui: &mut Ui, stamp: Stamp, add: impl FnOnce(&mut Ui) -> R) -> R {
    let own = ui.id().with(FIELDS);
    let exchange = |ui: &Ui| {
        ui.data_mut(|data| {
            let (fields, next) = (Id::new(FIELDS), Id::new(NEXT_FIELD));
            let current = (
                data.remove_temp::<Fields>(fields).unwrap_or_default(),
                data.remove_temp::<NextField>(next).flatten(),
            );
            let (mine, after) = data
                .remove_temp::<(Fields, NextField)>(own)
                .unwrap_or_default();
            data.insert_temp(fields, mine);
            data.insert_temp(next, after);
            data.insert_temp(own, current);
        });
    };
    exchange(ui);
    begin(ui, stamp);
    let result = add(ui);
    exchange(ui);
    result
}

pub(crate) fn select_all(ui: &Ui, id: Id, initial: &str) -> bool {
    let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) else {
        return false;
    };
    let length = ui
        .data(|data| data.get_temp::<String>(id))
        .map_or_else(|| initial.chars().count(), |draft| draft.chars().count());
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(length),
        )));
    state.store(ui.ctx(), id);
    true
}

// An explicit edit can match the rounded label that was already displayed.
pub(super) fn typed_text(ui: &Ui, id: Id) -> bool {
    let (focused, was_focused) =
        ui.memory(|memory| (memory.has_focus(id), memory.had_focus_last_frame(id)));
    let typed = focused
        && ui.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Text(text) | egui::Event::Paste(text)
                    | egui::Event::Ime(egui::ImeEvent::Commit(text))
                        if !text.is_empty() && text != "\n" && text != "\r"
                )
            })
        });
    let key = id.with("mixer-typed-text");
    ui.data_mut(|data| {
        let typed = typed || was_focused && data.get_temp::<bool>(key).unwrap_or(false);
        if focused && typed {
            data.insert_temp(key, true);
        } else {
            data.remove::<bool>(key);
        }
        typed
    })
}

pub(super) fn field(
    ui: &mut Ui,
    value: &mut f64,
    range: RangeInclusive<f64>,
    scale: Scale,
    name: &str,
    stamp: Stamp,
) -> egui::Response {
    let id = ui.next_auto_id();
    let owner = id.with("mixer-edit-stamp");
    let previous = ui.data(|data| data.get_temp::<(Stamp, String)>(owner));
    let starting = previous.is_none();
    let stale = previous.as_ref().is_some_and(|(was, _)| *was != stamp);
    if stale || ui.input(|input| !input.focused || input.key_pressed(egui::Key::Escape)) {
        ui.memory_mut(|memory| memory.surrender_focus(id));
        ui.data_mut(|data| data.remove::<String>(id));
    }
    let initial = previous
        .filter(|_| !stale)
        .map_or_else(|| scale.format(*value), |(_, initial)| initial);
    let typed = typed_text(ui, id);
    let max = *range.end();
    let start = initial.clone();
    let response = ui.add(
        egui::DragValue::new(value)
            .range(range)
            .clamp_existing_to_range(false)
            .update_while_editing(false)
            .fixed_decimals(2)
            .speed(0.01)
            .custom_formatter(move |value, _| scale.format(value))
            .custom_parser(move |text| {
                (!stale && (typed || text != initial))
                    .then(|| scale.parse(text, max))
                    .flatten()
            }),
    );
    debug_assert_eq!(id, response.id);
    let focused = response.has_focus();
    let visible = ui.is_rect_visible(response.rect);
    if focused && (starting || response.double_clicked()) {
        select_all(ui, id, &start);
    }
    ui.data_mut(|data| {
        if focused {
            data.insert_temp(owner, (stamp, start));
        } else {
            data.remove::<(Stamp, String)>(owner);
        }
        if visible {
            data.get_temp_mut_or_default::<Vec<(Id, egui::LayerId)>>(Id::new(FIELDS))
                .push((id, ui.layer_id()));
        }
    });
    if focused {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });
    }
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::drag_value(true, *value);
        info.label = Some(name.into());
        info
    });
    if matches!(scale, Scale::Gain) {
        let units = loc("Typed numbers are in dB by default. Add × to enter a multiplier.");
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_description(units));
        response.on_hover_text(units)
    } else {
        response
    }
}

pub(super) fn rail_clicked(ui: &Ui, rail: &egui::Response) -> bool {
    rail.clicked_by(egui::PointerButton::Primary)
        || rail.contains_pointer() && ui.input(|input| input.pointer.primary_clicked())
}

pub(super) fn open_on_alt(ui: &Ui, rail: &egui::Response, field: &egui::Response) -> bool {
    let alt = ui.input(|input| input.modifiers.alt);
    if alt && rail_clicked(ui, rail) {
        field.request_focus();
    }
    alt && (rail.interact_pointer_pos().is_some() || rail_clicked(ui, rail))
}

pub(super) fn double_click_reset(ui: &Ui, response: &egui::Response, stamp: Stamp) -> bool {
    if !rail_clicked(ui, response) {
        return false;
    }
    // egui's global click count includes preceding clicks on other controls.
    let key = Id::new("mixer-last-rail-click");
    let time = ui.input(|input| input.time);
    let delay = ui.memory(|memory| memory.options.input_options.max_double_click_delay);
    ui.data_mut(|data| {
        let previous = data.get_temp::<(Stamp, Id, f64)>(key);
        data.insert_temp(key, (stamp, response.id, time));
        previous
            // The first click can itself take over from automation, which is an edit.
            .is_some_and(|(owner, id, at)| {
                owner.generation == stamp.generation && id == response.id && time - at < delay
            })
    })
}

#[cfg(test)]
mod tests {
    use super::parse_parameter_quantity;

    #[test]
    fn parameter_units_use_the_controls_display_scale() {
        for (text, unit, expected) in [
            ("−6 dB", "db", -6.0),
            ("175 %", "%", 175.0),
            ("90°", "°", 90.0),
            ("1.5k", "hz", 1500.0),
            ("1,5 kHz", "hz", 1500.0),
            ("L 30", "balance", -30.0),
            ("1/16", "/16", 1.0),
            ("4:1", "ratio", 4.0),
            ("250 ms", "s", 0.25),
            ("250 µs", "ms", 0.25),
        ] {
            assert_eq!(
                parse_parameter_quantity(text, unit),
                Some(expected),
                "{text}"
            );
        }
        assert_eq!(parse_parameter_quantity("2 ms", "hz"), None);
        assert_eq!(parse_parameter_quantity("1/0", "/16"), None);
    }
}
