// SPDX-License-Identifier: AGPL-3.0-only
// Nota EnvelopePointsSection.cs, EnvelopeRuler.cs, and EnvelopeSegments.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::editor::field::{self, Beats, Input};
use crate::settings::loc;
use crate::workspace_ui::time_ruler::time_text;

#[derive(Clone, Copy)]
pub(super) enum Edit {
    Move(f64, bool),
    Level(f64),
    Gain(f64),
    Set(f64),
    Line(LineShape),
    Bend(f64, bool),
}

#[derive(Clone, Copy)]
struct Segment {
    from: usize,
    to: usize,
    line: LineShape,
}

fn segments(items: &[Item]) -> Vec<Segment> {
    let single = items.iter().filter(|i| i.selected).count() == 1;
    let jump = edits::GAP * 1.5;
    let mut result = Vec::new();
    for (from, pair) in items.windows(2).enumerate() {
        if !pair[0].selected {
            continue;
        }
        let a = pair[0].point;
        let b = pair[1].point;
        let step = items.get(from + 2).is_some_and(|next| {
            (a.value - b.value).abs() < 1e-6
                && b.beat - a.beat > edits::GAP / 4.
                && next.point.beat - b.beat <= jump
        });
        let to = from + 1 + usize::from(step);
        if (single || pair[1].selected || items[to].selected)
            && items[to].point.beat - a.beat > jump
        {
            let line = if step {
                LineShape::Steps
            } else if a.curve != 0. {
                LineShape::Curve
            } else {
                LineShape::Line
            };
            result.push(Segment { from, to, line });
        }
    }
    result
}

impl Edit {
    pub(super) fn apply(
        self,
        items: &[Item],
        range: Option<TimeRange>,
        bounds: Bounds,
        frame: Frame<'_>,
    ) -> Vec<Item> {
        let cut = range.map(|r| edits::cut(items, r, bounds));
        let base = cut.as_deref().unwrap_or(items);
        let mut changed = base.to_vec();
        let Some((first, last, low, high)) = edits::span(&changed) else {
            return items.to_vec();
        };
        match self {
            Self::Line(line) => {
                let mut cursor = 0;
                changed.clear();
                for seg in segments(base).into_iter().filter(|s| s.line != line) {
                    if seg.from < cursor {
                        continue;
                    }
                    changed.extend_from_slice(&base[cursor..seg.from]);
                    let mut start = base[seg.from];
                    start.point.curve = if line == LineShape::Curve { 0.4 } else { 0. };
                    changed.push(start);
                    if line == LineShape::Steps {
                        let end = base[seg.to];
                        changed.push(Item {
                            point: Point {
                                beat: end.point.beat - edits::GAP,
                                value: start.point.value,
                                curve: 0.,
                            },
                            selected: end.selected,
                        });
                    }
                    cursor = seg.to;
                }
                changed.extend_from_slice(&base[cursor..]);
            }
            Self::Bend(amount, relative) => {
                for seg in segments(&changed)
                    .into_iter()
                    .filter(|s| s.line != LineShape::Steps)
                {
                    let curve = &mut changed[seg.from].point.curve;
                    *curve = (if relative { *curve + amount } else { amount }).clamp(-1., 1.);
                }
            }
            Self::Move(delta, snap) => {
                let by = if snap && delta != 0. {
                    frame.snap(first.beat + delta) - first.beat
                } else {
                    delta
                };
                let by = by.clamp((-first.beat).min(0.), (bounds.length - last.beat).max(0.));
                for item in changed.iter_mut().filter(|item| item.selected) {
                    item.point.beat += by;
                }
                edits::sort(&mut changed);
            }
            _ => {
                let min = minimum(bounds.lane);
                for item in changed.iter_mut().filter(|item| item.selected) {
                    let value = &mut item.point.value;
                    *value = match self {
                        Self::Set(to) => to.clamp(min, 1.),
                        Self::Level(by) => {
                            *value + by.clamp((min - low).min(0.), (1. - high).max(0.))
                        }
                        Self::Gain(db) if high > 0. => {
                            *value * 10_f64.powf(db / 20.).min(1. / high)
                        }
                        _ => *value,
                    }
                    .clamp(min, 1.);
                }
            }
        }
        if changed == base {
            items.to_vec()
        } else {
            changed
        }
    }
}

#[derive(Clone, Copy)]
struct Ruler {
    origin: f64,
    scale: f64,
    bar: u32,
    bpm: Option<f64>,
}

impl Ruler {
    fn format(self, beat: f64) -> String {
        let song = self.origin + beat * self.scale;
        self.bpm.map_or_else(
            || Beats::Position.format(song, self.bar),
            |bpm| time_text(song * 60. / bpm, 3),
        )
    }

    fn read(self, typed: &str, relative: bool) -> Option<f64> {
        let song = if let Some(bpm) = self.bpm {
            let (minutes, seconds) = match typed.split_once(':') {
                Some((min, sec)) if min.bytes().all(|b| b.is_ascii_digit()) => {
                    (min.parse::<u32>().ok()?, sec)
                }
                Some(_) => return None,
                None => (0, typed),
            };
            if !seconds.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                return None;
            }
            let seconds = seconds.parse::<f64>().ok()?;
            if typed.contains(':') && seconds >= 60. {
                return None;
            }
            (f64::from(minutes) * 60. + seconds) * bpm / 60.
        } else if relative {
            Beats::Duration.parse(typed, self.bar)?
        } else {
            Beats::Position.parse(typed, self.bar)?
        };
        let beat = (song - if relative { 0. } else { self.origin }) / self.scale;
        beat.is_finite().then_some(beat)
    }
}

fn between(a: String, b: String) -> String {
    if a == b { a } else { format!("{a} – {b}") }
}

fn shift(typed: &str) -> (Option<f64>, &str) {
    let Some(text) = typed.strip_prefix('+') else {
        return (None, typed);
    };
    let text = text.trim_start();
    text.strip_prefix('-')
        .map_or((Some(1.), text), |rest| (Some(-1.), rest.trim_start()))
}

fn amount(text: &str, unit: &str) -> Option<f64> {
    text.strip_suffix(unit)
        .unwrap_or(text)
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
}

/// A typed level in the unit that [`level`] shows.
pub(super) fn read_level(lane: Lane, text: &str) -> Option<f64> {
    let text = text.trim().replace('−', "-").replace(',', ".");
    match lane {
        Lane::Volume if matches!(text.as_str(), "-∞" | "-∞ dB" | "-inf") => Some(0.),
        Lane::Volume => Some(10_f64.powf(amount(&text, "dB")? / 20.)),
        Lane::Pan => crate::mixer::parse_pan(&text, 100.),
        Lane::Velocity => Some(amount(&text, "%")? / 100.),
    }
}

pub(super) fn level(lane: Lane, value: f64) -> String {
    match lane {
        Lane::Volume if value == 0. => "−∞ dB".into(),
        Lane::Volume => format!("{:.1} dB", 20. * value.log10()).replace('-', "−"),
        // As the mixer writes it (NotaNum.Pan).
        Lane::Pan => match (value * 100.).round_ties_even() {
            0. => "C".into(),
            pan if pan < 0. => format!("{}L", -pan),
            pan => format!("{pan}R"),
        },
        Lane::Velocity => format!("{:.0}%", value * 100.),
    }
}

#[derive(Clone, Copy)]
enum Reading {
    Position,
    Value,
    Curve,
}

impl Reading {
    fn parse(self, text: &str, ruler: Ruler, lane: Lane, first: f64) -> Option<Edit> {
        let text = text.trim().replace('−', "-").replace(',', ".");
        let (sign, part) = shift(&text);
        Some(match self {
            Reading::Position => {
                let at = ruler.read(part, sign.is_some())?;
                Edit::Move(sign.map_or(at - first, |sign| sign * at), false)
            }
            Reading::Value => match (sign, lane) {
                (None, _) => Edit::Set(read_level(lane, part)?),
                (Some(sign), Lane::Volume) => Edit::Gain(amount(part, "dB")? * sign),
                (Some(sign), Lane::Pan | Lane::Velocity) => {
                    Edit::Level(amount(part, "%")? / 100. * sign)
                }
            },
            _ => Edit::Bend(amount(&text, "%")? / 100., false),
        })
    }
}

pub(super) fn section(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    material: Material<'_>,
    time_bpm: Option<f64>,
    items: &[Item],
    bounds: Bounds,
    range: Option<TimeRange>,
) -> Option<(Edit, bool)> {
    let cut = range.map(|r| edits::cut(items, r, bounds));
    let items = cut.as_deref().unwrap_or(items);
    let Some((first, last, low, high)) = edits::span(items) else {
        ui.label(secondary(loc("Select a point or time range.")));
        return None;
    };
    let ruler = Ruler {
        scale: material.song_scale(),
        origin: if target.session_slot.is_some() {
            0.
        } else {
            material.origin
        },
        bar: target
            .song
            .meter
            .at_beat(target.clip.start)
            .marker
            .numerator,
        bpm: time_bpm,
    };
    let lane = bounds.lane;
    let segments = segments(items);
    let row = |ui: &mut Ui, reading: Reading, value: String, enabled: bool| {
        let label = match reading {
            Reading::Position => "Position",
            Reading::Value if lane == Lane::Volume => "Value (dB)",
            Reading::Value => "Value (%)",
            Reading::Curve => "Curve (%)",
        };
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                ui.label(label);
                let input = field::readout(ui, target, label, &value, |dy, mods| {
                    let (by, _) = drag(dy, mods);
                    match reading {
                        Reading::Position => ruler.format(first.beat + 8. * by),
                        Reading::Value => {
                            let min = minimum(lane);
                            let shift =
                                (by * (1. - min)).clamp((min - low).min(0.), (1. - high).max(0.));
                            between(level(lane, low + shift), level(lane, high + shift))
                        }
                        _ => format!("{:+.0}%", by * 200.),
                    }
                })?;
                Some(match input {
                    Input::Typed(text) => {
                        let edit = reading.parse(&text, ruler, lane, first.beat)?;
                        (edit, true)
                    }
                    Input::Drag {
                        dy,
                        modifiers,
                        released,
                    } => {
                        let (by, fine) = drag(dy, modifiers);
                        let edit = match reading {
                            Reading::Position => Edit::Move(8. * by, !fine),
                            Reading::Value => Edit::Level(by * (1. - minimum(lane))),
                            _ => Edit::Bend((by * 200.).round_ties_even() / 100., true),
                        };
                        (edit, released)
                    }
                })
            })
            .inner
        })
        .inner
    };
    let mut edits = row(
        ui,
        Reading::Position,
        between(ruler.format(first.beat), ruler.format(last.beat)),
        range.is_none(),
    );
    edits = edits.or(row(
        ui,
        Reading::Value,
        between(level(lane, low), level(lane, high)),
        true,
    ));
    let mut bends = segments
        .iter()
        .filter(|s| s.line != LineShape::Steps)
        .map(|s| (items[s.from].point.curve * 100.).round_ties_even());
    let first = bends.next();
    let curve = match first {
        None => "–".into(),
        Some(n) if bends.all(|b| b == n) => format!("{n:+.0}%"),
        _ => "Mixed".into(),
    };
    let line_rows = if ui.available_width() < 165. { 2. } else { 1. };
    let extra = |ui: &mut Ui| {
        ui.add_enabled_ui(!segments.is_empty(), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (line, name) in [
                    (LineShape::Line, "Straight"),
                    (LineShape::Curve, "Curve"),
                    (LineShape::Steps, "Step"),
                ] {
                    if ui
                        .selectable_label(
                            !segments.is_empty() && segments.iter().all(|s| s.line == line),
                            name,
                        )
                        .clicked()
                    {
                        edits = Some((Edit::Line(line), true));
                    }
                }
            });
        });
        edits = edits.or(row(ui, Reading::Curve, curve, first.is_some()));
    };
    if side_panel::fits(ui, line_rows + 1.) {
        extra(ui);
    } else {
        side_panel::more_menu(ui, extra);
    }
    edits
}

fn drag(dy: f64, mods: Modifiers) -> (f64, bool) {
    let fine = mods.shift || mods.ctrl || mods.command || mods.mac_cmd;
    (dy / if fine { 1400. } else { 140. }, fine)
}
