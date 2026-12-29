// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's EnvelopePanel and EnvelopeCopies.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::edits::{
    self, Bounds, CleanOptions, CopiedEnvelope, Item, Shape, ShapeOptions, TimeRange, Transform,
};
use super::points::{level, read_level};
use super::{
    ClipId, Frame, Key, Lane, Modifiers, Point, Pos2, Rect, Response, Stamp, Ui, egui, minimum,
    pos2, side_panel,
};

#[derive(Clone, Copy)]
pub(super) enum Action {
    All,
    Invert,
    Clear,
    Copy,
    Cut,
    Paste { between: bool, at: Option<f64> },
    Duplicate,
    Delete,
    ResetRange,
    Transform(Transform),
    Points(super::points::Edit),
    Shape,
    Clean,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum TimeAnchor {
    First,
    #[default]
    Centre,
    Last,
    Set,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum ValueAnchor {
    Low,
    #[default]
    Middle,
    High,
    Zero,
}

#[derive(Clone, Copy)]
enum Amount {
    Stretch,
    Tilt,
    Scale,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Section {
    #[default]
    Edit,
    Transform,
    Shapes,
    Clean,
}

#[derive(Clone, Copy)]
enum Preview {
    Shape,
    Clean,
    Transform(Transform),
    Points(super::points::Edit),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Handle {
    Left,
    Right,
    Top,
    Bottom,
    TiltLeft,
    TiltRight,
}

impl Handle {
    pub fn positions(rect: Rect) -> [(Self, Pos2); 6] {
        [
            (Self::TiltLeft, rect.left_top()),
            (Self::TiltRight, rect.right_top()),
            (Self::Left, rect.left_center()),
            (Self::Right, rect.right_center()),
            (Self::Top, rect.center_top()),
            (Self::Bottom, rect.center_bottom()),
        ]
    }

    pub fn hit(rect: Rect, pointer: Pos2) -> Option<Self> {
        Self::positions(rect)
            .into_iter()
            .map(|(handle, center)| (handle, center.distance(pointer)))
            .filter(|(_, distance)| *distance <= super::GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(handle, _)| handle)
    }

    pub fn transform(
        self,
        items: &[Item],
        frame: Frame<'_>,
        [at, from]: [Pos2; 2],
        free: bool,
        lane: Lane,
        db: bool,
    ) -> Option<Transform> {
        let (first, last, low, high) = edits::span(items)?;
        let span = last.beat - first.beat;
        let beats = frame.raw_beat(at.x) - frame.raw_beat(from.x);
        let value =
            f64::from(from.y - at.y) / f64::from(frame.rect.height()) * (1.0 - minimum(lane));
        let snap = |beat| {
            if free || (at.x - from.x).abs() <= 3.0 {
                beat
            } else {
                frame.grid.snap(beat)
            }
        };
        let db = db && lane == Lane::Volume;
        let factor = |anchor: f64, from: f64, to: f64| {
            let convert = |value: f64| if db { value.max(1e-3).ln() } else { value };
            let (anchor, from, to) = (convert(anchor), convert(from), convert(to));
            if (from - anchor).abs() < 1e-9 {
                1.0
            } else {
                ((to - anchor) / (from - anchor)).max(0.0)
            }
        };
        Some(match self {
            Self::Left if span > 0.0 => Transform::Stretch {
                anchor: last.beat,
                factor: (last.beat - snap(first.beat + beats)) / span,
            },
            Self::Right if span > 0.0 => Transform::Stretch {
                anchor: first.beat,
                factor: (snap(last.beat + beats) - first.beat) / span,
            },
            Self::Top => Transform::Scale {
                anchor: low,
                factor: factor(low, high, high + value),
                db,
            },
            Self::Bottom => Transform::Scale {
                anchor: high,
                factor: factor(high, low, low + value),
                db,
            },
            Self::TiltLeft => Transform::Tilt {
                anchor: last.beat,
                rise: -value,
            },
            Self::TiltRight => Transform::Tilt {
                anchor: first.beat,
                rise: value,
            },
            _ => return None,
        })
    }
}

pub(super) struct Controls {
    clipboard: Option<CopiedEnvelope>,
    pub pending: Option<Action>,
    pub range: Option<TimeRange>,
    view: Option<Preview>,
    section: Section,
    amount_owner: Option<(ClipId, Stamp)>,
    amount_drawn: bool,
    time: TimeAnchor,
    value: ValueAnchor,
    anchor: f64,
    pub db: bool,
    stretch: f64,
    tilt: f64,
    scale: f64,
    shape: ShapeOptions,
    clean: CleanOptions,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            clipboard: None,
            pending: None,
            range: None,
            view: None,
            section: Section::Edit,
            amount_owner: None,
            amount_drawn: false,
            time: TimeAnchor::Centre,
            value: ValueAnchor::Middle,
            anchor: 0.0,
            db: true,
            stretch: 1.0,
            tilt: 0.0,
            scale: 1.0,
            shape: ShapeOptions::default(),
            clean: CleanOptions::default(),
        }
    }
}

impl Controls {
    pub fn cancel(&mut self) {
        self.pending = None;
        self.view = None;
        self.amount_owner = None;
        self.stretch = 1.0;
        self.tilt = 0.0;
        self.scale = 1.0;
    }

    pub fn begin_frame(&mut self, owner: (ClipId, Stamp)) {
        self.view = None;
        self.amount_drawn = false;
        if self.amount_owner.is_some_and(|held| held != owner) {
            self.cancel();
        }
    }

    pub fn holding_amount(&self, owner: (ClipId, Stamp)) -> bool {
        self.amount_owner == Some(owner)
    }

    pub fn has_copy(&self) -> bool {
        self.clipboard.is_some()
    }

    pub fn finish_frame(&mut self) {
        if !self.amount_drawn && self.amount_owner.is_some() {
            self.cancel();
        }
    }

    pub fn menu(&mut self, ui: &mut Ui, items: &[Item], bounds: Bounds, owner: (ClipId, Stamp)) {
        let has_selection = self.range.is_some() || items.iter().any(|item| item.selected);
        let can_transform =
            self.range.is_some() || items.iter().filter(|item| item.selected).nth(1).is_some();
        ui.set_max_width(220.0);
        ui.horizontal_wrapped(|ui| {
            for (section, label) in [
                (Section::Edit, "Edit"),
                (Section::Transform, "Transform"),
                (Section::Shapes, "Shapes"),
                (Section::Clean, "Clean up"),
            ] {
                ui.selectable_value(&mut self.section, section, label);
            }
        });
        ui.separator();
        if self.section == Section::Edit {
            self.commands(ui, has_selection, can_transform, None);
        } else {
            self.show_section(ui, self.section, items, bounds, owner, true);
        }
    }

    pub fn panel_section(
        &mut self,
        ui: &mut Ui,
        section: super::super::side_panel::Section,
        items: &[Item],
        bounds: Bounds,
        owner: (ClipId, Stamp),
        picked: bool,
    ) {
        use super::side_panel::Section as Panel;
        let section = match section {
            Panel::EnvelopeTransform => Section::Transform,
            Panel::EnvelopeShapes => {
                let destination = if self.range.is_some() {
                    "Into range"
                } else if edits::selected_range(items, bounds).is_some() {
                    "Into selection"
                } else {
                    "Into clip"
                };
                section.heading(ui, destination);
                Section::Shapes
            }
            Panel::EnvelopeCleanUp => {
                if items.len() > 2 && (self.clean.smooth > 0. || self.clean.simplify > 0.) {
                    let count = self.clean.apply(items, self.range, bounds).len();
                    section.heading(ui, &format!("{} → {count} points", items.len()));
                } else {
                    let detail = if self.clean.leave_selected
                        || !items.iter().any(|i| i.selected) && self.range.is_none()
                    {
                        "Envelope"
                    } else if self.range.is_some() {
                        "Range"
                    } else {
                        "Selection"
                    };
                    section.heading(ui, detail);
                }
                Section::Clean
            }
            _ => return,
        };
        self.show_section(ui, section, items, bounds, owner, picked);
    }

    fn show_section(
        &mut self,
        ui: &mut Ui,
        section: Section,
        items: &[Item],
        bounds: Bounds,
        owner: (ClipId, Stamp),
        picked: bool,
    ) {
        match section {
            Section::Transform => {
                if self.range.is_some()
                    || items.iter().filter(|item| item.selected).nth(1).is_some()
                {
                    self.transform_options(ui, items, bounds, owner);
                } else {
                    ui.label("Select two points or a time range.");
                }
            }
            Section::Shapes => {
                if picked {
                    self.view = Some(Preview::Shape);
                }
                self.shape_options(ui, bounds.lane);
            }
            Section::Clean => {
                if items.len() >= 3 {
                    if picked {
                        self.view = Some(Preview::Clean);
                    }
                    self.clean_options(ui, items, bounds);
                } else {
                    ui.label("At least three points are needed.");
                }
            }
            Section::Edit => {}
        }
    }

    pub fn context_menu(&mut self, response: &Response, selected: usize, at: f64) {
        response.context_menu(|ui| {
            self.commands(
                ui,
                self.range.is_some() || selected > 0,
                self.range.is_some() || selected > 1,
                Some(at),
            );
        });
    }

    fn commands(&mut self, ui: &mut Ui, selected: bool, transform: bool, at: Option<f64>) {
        for (label, enabled, action) in [
            ("Select all points", true, Action::All),
            ("Cut points", selected, Action::Cut),
            ("Copy points", selected, Action::Copy),
            (
                "Paste replacing",
                self.clipboard.is_some(),
                Action::Paste { between: false, at },
            ),
            (
                "Paste between points",
                self.clipboard.is_some(),
                Action::Paste { between: true, at },
            ),
            ("Duplicate points", selected, Action::Duplicate),
            ("Delete points", selected, Action::Delete),
            ("Reset range", self.range.is_some(), Action::ResetRange),
            (
                "Reverse time",
                transform,
                Action::Transform(Transform::Reverse),
            ),
            ("Flip values", transform, Action::Transform(Transform::Flip)),
        ] {
            if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                self.pending = Some(action);
                ui.close();
            }
        }
    }

    fn transform_options(
        &mut self,
        ui: &mut Ui,
        items: &[Item],
        bounds: Bounds,
        owner: (ClipId, Stamp),
    ) {
        self.amount_drawn = true;
        let cut = self.range.map(|range| edits::cut(items, range, bounds));
        let Some((first, last, low, high)) = edits::span(cut.as_deref().unwrap_or(items)) else {
            return;
        };
        let old_anchor = match self.time {
            TimeAnchor::First => first.beat,
            TimeAnchor::Centre => (first.beat + last.beat) * 0.5,
            TimeAnchor::Last => last.beat,
            TimeAnchor::Set => self.anchor.clamp(0.0, bounds.length),
        };
        egui::ComboBox::from_id_salt("clip-envelope-time-anchor")
            .selected_text(match self.time {
                TimeAnchor::First => "First",
                TimeAnchor::Centre => "Centre",
                TimeAnchor::Last => "Last",
                TimeAnchor::Set => "Set",
            })
            .show_ui(ui, |ui| {
                for (anchor, label) in [
                    (TimeAnchor::First, "First"),
                    (TimeAnchor::Centre, "Centre"),
                    (TimeAnchor::Last, "Last"),
                    (TimeAnchor::Set, "Set"),
                ] {
                    if ui.selectable_value(&mut self.time, anchor, label).changed()
                        && anchor == TimeAnchor::Set
                    {
                        self.anchor = old_anchor;
                    }
                }
            });
        if self.time == TimeAnchor::Set {
            ui.add(
                egui::DragValue::new(&mut self.anchor)
                    .range(0.0..=bounds.length)
                    .speed(0.01)
                    .suffix(" beats"),
            );
        }
        let anchor = match self.time {
            TimeAnchor::First => first.beat,
            TimeAnchor::Centre => (first.beat + last.beat) * 0.5,
            TimeAnchor::Last => last.beat,
            TimeAnchor::Set => self.anchor.clamp(0.0, bounds.length),
        };
        if bounds.lane == Lane::Volume && self.value == ValueAnchor::Zero {
            self.value = ValueAnchor::Middle;
        }
        let value = match self.value {
            ValueAnchor::Low => low,
            ValueAnchor::Middle => (low + high) * 0.5,
            ValueAnchor::High => high,
            ValueAnchor::Zero => 0.0,
        };
        let menu = egui::containers::menu::is_in_menu(ui);
        let all = [Amount::Stretch, Amount::Tilt, Amount::Scale];
        let shown = if menu || side_panel::fits(ui, 4.) {
            3
        } else if side_panel::fits(ui, 2.) {
            1
        } else {
            0
        };
        self.amounts(ui, &all[..shown], bounds.lane, owner, anchor, value);
        let mirror_rows = if ui.available_width() >= 175. { 1. } else { 2. };
        let scaling_rows = if bounds.lane == Lane::Volume { 2. } else { 1. };
        if shown == all.len() && (menu || side_panel::fits(ui, mirror_rows + scaling_rows)) {
            self.scaling(ui, bounds.lane);
            self.mirrors(ui);
        } else {
            let show_mirrors = side_panel::fits(ui, mirror_rows + 1.);
            if show_mirrors {
                self.mirrors(ui);
            }
            side_panel::more_menu(ui, |ui| {
                self.amounts(ui, &all[shown..], bounds.lane, owner, anchor, value);
                if !show_mirrors {
                    self.mirrors(ui);
                }
                self.scaling(ui, bounds.lane);
            });
        }
    }

    fn mirrors(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Reverse time").clicked() {
                self.pending = Some(Action::Transform(Transform::Reverse));
            }
            if ui.button("Flip values").clicked() {
                self.pending = Some(Action::Transform(Transform::Flip));
            }
        });
    }

    fn scaling(&mut self, ui: &mut Ui, lane: Lane) {
        egui::ComboBox::from_id_salt("clip-envelope-value-anchor")
            .selected_text(match self.value {
                ValueAnchor::Low => "Low",
                ValueAnchor::Middle => "Middle",
                ValueAnchor::High => "High",
                ValueAnchor::Zero => "Zero",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.value, ValueAnchor::Low, "Low");
                ui.selectable_value(&mut self.value, ValueAnchor::Middle, "Middle");
                ui.selectable_value(&mut self.value, ValueAnchor::High, "High");
                if lane == Lane::Pan {
                    ui.selectable_value(&mut self.value, ValueAnchor::Zero, "Zero");
                }
            });
        if lane == Lane::Volume {
            ui.checkbox(&mut self.db, "Scale in dB");
        }
    }

    fn amounts(
        &mut self,
        ui: &mut Ui,
        amounts: &[Amount],
        lane: Lane,
        owner: (ClipId, Stamp),
        anchor: f64,
        value: f64,
    ) {
        for &amount in amounts {
            let (label, setting, limits, rest) = match amount {
                Amount::Stretch => ("Stretch time", &mut self.stretch, 0.05..=10.0, 1.0),
                Amount::Tilt => ("Tilt", &mut self.tilt, -1.0..=1.0, 0.0),
                Amount::Scale => ("Scale values", &mut self.scale, 0.0..=10.0, 1.0),
            };
            let enabled = self.range.is_none() || !matches!(amount, Amount::Stretch);
            let response = ui
                .horizontal_wrapped(|ui| {
                    ui.label(label);
                    ui.add_enabled(
                        enabled,
                        egui::DragValue::new(setting)
                            .range(limits)
                            .speed(0.01)
                            .update_while_editing(false),
                    )
                })
                .inner;
            let change = match amount {
                Amount::Stretch => Transform::Stretch {
                    anchor,
                    factor: *setting,
                },
                Amount::Tilt => Transform::Tilt {
                    anchor,
                    rise: *setting * (1.0 - minimum(lane)),
                },
                Amount::Scale => Transform::Scale {
                    anchor: value,
                    factor: *setting,
                    db: self.db && lane == Lane::Volume,
                },
            };
            if response.drag_started() {
                self.amount_owner = Some(owner);
            }
            if response.dragged() && self.amount_owner == Some(owner) {
                self.view = Some(Preview::Transform(change));
            } else if (response.drag_stopped() && self.amount_owner == Some(owner))
                || (response.changed()
                    && !response.dragged()
                    && !response.drag_stopped()
                    && self.amount_owner.is_none())
            {
                self.pending = Some(Action::Transform(change));
                self.amount_owner = None;
                *setting = rest;
            }
        }
    }

    fn shape_options(&mut self, ui: &mut Ui, lane: Lane) {
        let choices = [
            (Shape::Ramp, "Ramp"),
            (Shape::Sine, "Sine"),
            (Shape::Triangle, "Triangle"),
            (Shape::Square, "Square"),
            (Shape::Adsr, "ADSR"),
        ];
        let label = choices
            .iter()
            .find(|(s, _)| *s == self.shape.shape)
            .unwrap()
            .1;
        let shapes = |ui: &mut Ui| {
            for (shape, label) in choices {
                if shape_button(ui, shape, label, self.shape.shape == shape).clicked() {
                    self.shape.shape = shape;
                }
            }
        };
        let menu = egui::containers::menu::is_in_menu(ui);
        if !menu && (!side_panel::fits(ui, 5.) || ui.available_width() < 160.) {
            egui::ComboBox::from_id_salt("envelope-shape")
                .selected_text(label)
                .show_ui(ui, shapes);
        } else {
            ui.horizontal_wrapped(shapes);
        }
        ui.horizontal(|ui| {
            ui.label("Repeats");
            ui.add(egui::DragValue::new(&mut self.shape.repeats).range(1..=16));
        });
        // A height is a share of the envelope's range and reads as the level it stands for.
        let least = minimum(lane);
        let says = move |height: f64, _| level(lane, least + height * (1. - least));
        let reads = move |text: &str| Some((read_level(lane, text)? - least) / (1. - least));
        let heights = |ui: &mut Ui, shape: &mut ShapeOptions| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Low / high");
                let (low, high) = (shape.low, shape.high);
                for (value, range) in [(&mut shape.low, 0.0..=high), (&mut shape.high, low..=1.0)] {
                    ui.add(
                        egui::DragValue::new(value)
                            .range(range)
                            .speed(0.01)
                            .custom_formatter(says)
                            .custom_parser(reads)
                            .update_while_editing(false),
                    );
                }
            });
        };
        let mode = |ui: &mut Ui, shape: &mut ShapeOptions| {
            ui.checkbox(&mut shape.combine, "Combine with envelope");
        };
        let wide = ui.available_width() >= 160.;
        let show_heights = menu || side_panel::fits(ui, if wide { 3. } else { 5. });
        let show_mode = show_heights || side_panel::fits(ui, if wide { 2. } else { 3. });
        if show_heights {
            heights(ui, &mut self.shape);
        }
        if show_mode {
            mode(ui, &mut self.shape);
        }
        ui.horizontal(|ui| {
            let short = ui.available_width() < 150. && !show_heights;
            let insert = ui.button(if short { "Insert" } else { "Insert shape" });
            insert.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    insert.enabled(),
                    "Insert shape",
                )
            });
            if insert.clicked() {
                self.pending = Some(Action::Shape);
                if menu {
                    ui.close();
                }
            }
            if !show_heights {
                side_panel::more_menu(ui, |ui| {
                    if !show_mode {
                        mode(ui, &mut self.shape);
                    }
                    heights(ui, &mut self.shape);
                });
            }
        });
    }

    fn clean_options(&mut self, ui: &mut Ui, items: &[Item], bounds: Bounds) {
        ui.horizontal(|ui| {
            ui.label("Smooth");
            ui.add(
                egui::DragValue::new(&mut self.clean.smooth)
                    .range(0.0..=1.0)
                    .speed(0.01),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Simplify");
            ui.add(
                egui::DragValue::new(&mut self.clean.simplify)
                    .range(0.0..=1.0)
                    .speed(0.01),
            );
        });
        let leave = |ui: &mut Ui, options: &mut CleanOptions| {
            ui.checkbox(&mut options.leave_selected, "Leave selected points");
        };
        let menu = egui::containers::menu::is_in_menu(ui);
        let inline =
            menu || side_panel::fits(ui, if ui.available_width() < 165. { 3. } else { 2. });
        if inline {
            leave(ui, &mut self.clean);
        }
        if menu {
            let count = self.clean.apply(items, self.range, bounds).len();
            ui.label(format!("{} → {count} points", items.len()));
        }
        ui.horizontal(|ui| {
            let short = !inline && ui.available_width() < 165.;
            let apply = ui.add_enabled(
                self.clean.smooth > 0.0 || self.clean.simplify > 0.0,
                egui::Button::new(if short { "Apply" } else { "Apply clean up" }),
            );
            apply.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    apply.enabled(),
                    "Apply clean up",
                )
            });
            if apply.clicked() {
                self.pending = Some(Action::Clean);
                if menu {
                    ui.close();
                }
            }
            if !inline {
                side_panel::more_menu(ui, |ui| leave(ui, &mut self.clean));
            }
        });
    }

    pub fn keyboard(&mut self, response: &Response) {
        use crate::arrangement::ClipClipboardAction;
        let shortcut = response.ctx.input_mut(|input| {
            if input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::V) {
                input
                    .events
                    .retain(|event| !matches!(event, egui::Event::Paste(_)));
                return Some(Action::Paste {
                    between: true,
                    at: None,
                });
            }
            if input.consume_key(Modifiers::COMMAND, Key::A) {
                return Some(Action::All);
            }
            if input.consume_key(Modifiers::COMMAND, Key::D) {
                return Some(Action::Duplicate);
            }
            if input.consume_key(Modifiers::NONE, Key::Delete)
                || input.consume_key(Modifiers::NONE, Key::Backspace)
            {
                return Some(Action::Delete);
            }
            match crate::arrangement::clipboard_shortcut(input)? {
                ClipClipboardAction::Copy => Some(Action::Copy),
                ClipClipboardAction::Cut => Some(Action::Cut),
                ClipClipboardAction::Paste => Some(Action::Paste {
                    between: false,
                    at: None,
                }),
                ClipClipboardAction::PasteLinked => None,
            }
        });
        if self.pending.is_none() {
            self.pending = shortcut;
        }
    }

    pub fn points(&mut self, owner: (ClipId, Stamp), input: Option<(super::points::Edit, bool)>) {
        if let Some((edit, commit)) = input {
            if commit {
                self.pending = Some(Action::Points(edit));
                self.amount_owner = None;
            } else {
                self.amount_owner = Some(owner);
                self.amount_drawn = true;
                self.view = Some(Preview::Points(edit));
            }
        }
    }

    pub fn preview(
        &self,
        items: &[Item],
        bounds: Bounds,
        frame: Frame<'_>,
    ) -> Option<(Vec<Item>, bool)> {
        match self.view? {
            Preview::Points(edit) => Some((edit.apply(items, self.range, bounds, frame), true)),
            Preview::Shape => Some((self.shape.insert(items, self.range, bounds), false)),
            Preview::Clean => Some((self.clean.apply(items, self.range, bounds), false)),
            Preview::Transform(transform) => Some((self.transform(transform, items, bounds), true)),
        }
    }

    pub fn apply(
        &mut self,
        action: Action,
        items: &[Item],
        frame: Frame<'_>,
        bounds: Bounds,
        playhead: f64,
    ) -> Vec<Item> {
        self.view = None;
        match action {
            Action::Points(edit) => edit.apply(items, self.range, bounds, frame),
            Action::All | Action::Invert | Action::Clear => {
                self.range = None;
                items
                    .iter()
                    .map(|item| Item {
                        selected: bounds.shows(item.point.beat)
                            && match action {
                                Action::All => true,
                                Action::Invert => !item.selected,
                                _ => false,
                            },
                        ..*item
                    })
                    .collect()
            }
            Action::Copy | Action::Cut => {
                if let Some(copy) = CopiedEnvelope::new(items, self.range, bounds) {
                    self.clipboard = Some(copy);
                    if matches!(action, Action::Cut) {
                        if let Some(range) = self.range {
                            return edits::reset_range(items, range, bounds);
                        }
                        return items
                            .iter()
                            .copied()
                            .filter(|item| !item.selected)
                            .collect();
                    }
                }
                items.to_vec()
            }
            Action::Paste { between, at } => {
                if let Some(copy) = &self.clipboard {
                    let playhead = frame.material.position(playhead).unwrap_or(-1.);
                    let at = self.range.map(|range| range.start).or(at).unwrap_or(
                        if (0.0..=bounds.length).contains(&playhead) {
                            playhead
                        } else {
                            0.0
                        },
                    );
                    let (result, range) = copy.paste(items, at, between, bounds);
                    self.range = range;
                    result
                } else {
                    items.to_vec()
                }
            }
            Action::Duplicate => {
                if let Some(copy) = CopiedEnvelope::new(items, self.range, bounds) {
                    let last = edits::span(items).map_or(0.0, |(_, last, _, _)| last.beat);
                    let at = self
                        .range
                        .map_or_else(|| last + frame.grid.step(last), |range| range.end);
                    if at < bounds.length - 1e-6 {
                        let (result, range) = copy.paste(items, at, false, bounds);
                        self.range = range;
                        return result;
                    }
                }
                items.to_vec()
            }
            Action::Delete => match self.range {
                Some(range) if items.iter().any(|item| item.selected) => {
                    edits::cut(items, range, bounds)
                        .into_iter()
                        .filter(|item| !item.selected)
                        .collect()
                }
                _ => items
                    .iter()
                    .copied()
                    .filter(|item| !item.selected)
                    .collect(),
            },
            Action::ResetRange => self.range.map_or_else(
                || items.to_vec(),
                |range| edits::reset_range(items, range, bounds),
            ),
            Action::Transform(transform) => self.transform(transform, items, bounds),
            Action::Shape => self.shape.insert(items, self.range, bounds),
            Action::Clean => {
                let result = self.clean.apply(items, self.range, bounds);
                self.clean.smooth = 0.0;
                self.clean.simplify = 0.0;
                result
            }
        }
    }

    fn transform(&self, transform: Transform, items: &[Item], bounds: Bounds) -> Vec<Item> {
        if self.range.is_some() && matches!(transform, Transform::Stretch { .. }) {
            return items.to_vec();
        }
        let cut = self.range.map(|range| edits::cut(items, range, bounds));
        let base = cut.as_deref().unwrap_or(items);
        let result = transform.apply(base, bounds);
        if result == base {
            items.to_vec()
        } else {
            result
        }
    }
}

pub(super) fn selection_frame(frame: Frame<'_>, lane: Lane, items: &[Item]) -> Option<Rect> {
    items.iter().filter(|item| item.selected).nth(1)?;
    let (first, last, low, high) = edits::span(items)?;
    let clip = frame.rect.shrink(5.0);
    let rect = Rect::from_min_max(
        pos2(
            (frame.x(first.beat) - 10.0).max(clip.left()),
            (frame.y(lane, high) - 10.0).max(clip.top()),
        ),
        pos2(
            (frame.x(last.beat) + 10.0).min(clip.right()),
            (frame.y(lane, low) + 10.0).min(clip.bottom()),
        ),
    );
    rect.is_positive().then_some(rect)
}

pub(super) fn points(items: &[Item]) -> Vec<Point> {
    items.iter().map(|item| item.point).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_frame_grabs_the_nearest_scale_handle() {
        let rect = Rect::from_min_max(pos2(5.0, 30.0), pos2(15.0, 60.0));
        assert_eq!(Handle::hit(rect, rect.center_top()), Some(Handle::Top));
        assert_eq!(Handle::hit(rect, rect.left_top()), Some(Handle::TiltLeft));
        assert_eq!(Handle::hit(rect, rect.right_top()), Some(Handle::TiltRight));
    }
}

/// A shape's name behind its outline, as Glyph.cs draws it on a 24 px field.
fn shape_button(ui: &mut Ui, shape: Shape, label: &str, selected: bool) -> Response {
    const SIZE: f32 = 16.;
    let id = egui::Id::new("envelope-shape-outline");
    let outline = egui::Atom::custom(id, egui::Vec2::splat(SIZE));
    let button = egui::Button::selectable(selected, (outline, label)).atom_ui(ui);
    if let Some(area) = button.rect(id) {
        let at = |[x, y]: [f32; 2]| area.min + egui::vec2(x, y) * (SIZE / 24.);
        let points: Vec<_> = match shape {
            Shape::Ramp => [[3., 17.], [21., 7.]].map(at).into(),
            Shape::Triangle => [[3., 17.], [12., 7.], [21., 17.]].map(at).into(),
            Shape::Square => [
                [3., 17.],
                [3., 7.],
                [12., 7.],
                [12., 17.],
                [21., 17.],
                [21., 7.],
            ]
            .map(at)
            .into(),
            Shape::Adsr => [[3., 17.], [7., 7.], [11., 12.], [16., 12.], [21., 17.]]
                .map(at)
                .into(),
            Shape::Sine => (0..=18_u8)
                .map(f32::from)
                .map(|x| at([3. + x, 12. + 5. * (x / 18. * std::f32::consts::TAU).cos()]))
                .collect(),
        };
        let color = ui
            .style()
            .interact_selectable(&button.response, selected)
            .text_color();
        ui.painter().line(points, egui::Stroke::new(1.5, color));
    }
    button.response
}
