// SPDX-License-Identifier: AGPL-3.0-only
// Auto Shift views follow Nota AutoShiftViews and AutoShiftDeviceBody at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, ComboBox, FontId, Rect, Stroke, Ui};

use super::{Panel, physical::Dial, tabs_with_default};
use crate::theme::role;

pub(super) const NOTES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

const KEY: usize = 0;
const SCALE: usize = 1;
const AMOUNT: usize = 2;
const SPEED: usize = 3;
const SHIFT: usize = 4;
const MIX: usize = 5;
const RANGE: usize = 6;
const PRESERVE: usize = 7;
const SOURCE: usize = 8;
const FOLLOW: usize = 9;
const HUMAN: usize = 10;
const FINE: usize = 11;
const FORMANT: usize = 12;
const LOW: usize = 13;
const HIGH: usize = 14;
const SENSITIVITY: usize = 15;
const SKIP: usize = 16;
const CUSTOM: usize = 17;
const NOTE_C: usize = 18;
const MIDI_MODE: usize = 30;
const LATCH: usize = 31;
const OCTAVE: usize = 32;
const GLIDE: usize = 33;
const BEND_RANGE: usize = 34;
const BEND: usize = 35;

const TELEMETRY: usize = 32;
const HISTOGRAM: usize = TELEMETRY;
const DETECTED: usize = HISTOGRAM + 12;
const HISTORY: usize = 384;
const CORRECTED: usize = DETECTED + HISTORY;
const MIDI: usize = CORRECTED + HISTORY;

const PRESETS: [(&str, u16); 5] = [
    ("Chromatic", 0xfff),
    ("Major", 0xab5),
    ("Minor", 0x5ad),
    ("Penta Maj", 0x295),
    ("Penta Min", 0x4a9),
];
const MODES: [(&str, u16); 8] = [
    ("Harmonic Minor", 0x9ad),
    ("Melodic Minor", 0xaad),
    ("Dorian", 0x6ad),
    ("Phrygian", 0x5ab),
    ("Lydian", 0xad5),
    ("Mixolydian", 0x6b5),
    ("Blues", 0x4e9),
    ("Whole Tone", 0x555),
];
const VOICES: [(&str, u32, u32); 7] = [
    ("Voice · all", 36, 84),
    ("Voice · soprano", 57, 88),
    ("Voice · alto", 52, 84),
    ("Voice · tenor", 45, 76),
    ("Voice · baritone", 40, 69),
    ("Voice · bass", 36, 64),
    ("Instrument", 28, 96),
];

fn selected(panel: &Panel<'_>, index: usize, last: usize) -> usize {
    (panel.value(index) * last as f64)
        .round()
        .clamp(0.0, last as f64) as usize
}

fn rotate(mask: u16, semitones: i32) -> u16 {
    let n = semitones.rem_euclid(12);
    ((mask << n) | (mask >> (12 - n))) & 0xfff
}

fn mask(panel: &Panel<'_>, key: usize) -> u16 {
    if panel.value(CUSTOM) < 0.5 {
        return rotate(PRESETS[selected(panel, SCALE, 4)].1, key as i32);
    }
    (0..12).fold(0, |mask, i| {
        mask | u16::from(panel.value(NOTE_C + i) >= 0.5) << i
    })
}

fn set_custom(panel: &mut Panel<'_>, mask: u16) {
    for i in 0..12 {
        panel.set(NOTE_C + i, f64::from(u8::from(mask & (1 << i) != 0)));
    }
    panel.set(CUSTOM, 1.0);
}

fn toggle_note(panel: &mut Panel<'_>, mask: u16, i: usize) {
    let next = mask ^ (1 << i);
    if next != 0 {
        set_custom(panel, next);
    }
}

pub(super) fn note_name(note: i32) -> String {
    format!(
        "{}{}",
        NOTES[note.rem_euclid(12) as usize],
        note.div_euclid(12) - 1
    )
}

fn valid_pitch(note: f32) -> bool {
    note > 0.0 && note <= 152.0
}

fn scope_value(scope: &[f32], index: usize) -> Option<f32> {
    scope.get(index).copied().filter(|value| value.is_finite())
}

#[derive(Clone, Copy)]
struct PitchView {
    source: Option<ndms_engine::ScaleSource>,
    key: usize,
    mask: u16,
}

fn pitches(panel: &Panel<'_>) -> PitchView {
    let following = panel.value(FOLLOW) >= 0.5;
    let source = following
        .then(|| panel.session.auto_shift_scale_source(panel.card.id))
        .flatten();
    let followed = source.and_then(|s| s.scale);
    let key = selected(panel, KEY, 11);
    let (mut key, mut mask) = followed.map_or((key, mask(panel, key)), |s| {
        (usize::from(s.root()), s.mask())
    });
    // The MIDI target mask belongs to held notes, never to the Scale editor.
    if (following || panel.value(SOURCE) < 0.25)
        && panel.value(SOURCE) < 0.75
        && let Some(live) = scope_value(panel.scope, 26).filter(|n| (1.0..=4095.0).contains(n))
        && let Some(root) = scope_value(panel.scope, 27).filter(|n| (0.0..=11.0).contains(n))
    {
        key = root as usize;
        mask = live as u16;
    }
    PitchView { source, key, mask }
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, _: &super::compact::Controls) {
    let view = pitches(panel);
    let mask = scope_value(panel.scope, 26).map_or(view.mask, |n| n as u16);
    trace(ui, panel, mask, false);
    pitch_choices(ui, panel, view);
    panel.dials(
        ui,
        &[
            Dial::new(AMOUNT, "Amount"),
            Dial::new(SPEED, "Speed"),
            Dial::new(HUMAN, "Human"),
            Dial::new(MIX, "Dry/Wet"),
        ],
    );
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let view = pitches(panel);
    let default = if selected(panel, SOURCE, 2) == 2 {
        2
    } else {
        0
    };
    let tab = tabs_with_default(ui, &["Trace", "Scale", "MIDI"], default);
    if ui.available_width() >= 592. {
        ui.columns(2, |columns| {
            graph(&mut columns[0], panel, view, tab);
            controls(&mut columns[1], panel, view, tab);
            output(&mut columns[1], panel);
        });
    } else {
        if tab != 0 {
            controls(ui, panel, view, tab);
        }
        graph(ui, panel, view, tab);
        if tab == 0 {
            controls(ui, panel, view, tab);
        }
        output(ui, panel);
    }
}

fn graph(ui: &mut Ui, panel: &mut Panel<'_>, view: PitchView, tab: usize) {
    if tab == 1 {
        let editable = view.source.and_then(|s| s.scale).is_none();
        ui.add_enabled_ui(editable, |ui| histogram(ui, panel, view.key, view.mask));
        panel.dials(ui, &[Dial::new(FINE, "Fine"), Dial::new(RANGE, "Range")]);
    } else {
        let mask = scope_value(panel.scope, 26).map_or(view.mask, |v| v as u16);
        trace(ui, panel, mask, tab == 2);
        if tab == 2 {
            panel.dials(
                ui,
                &[Dial::new(GLIDE, "Glide"), Dial::new(BEND_RANGE, "Bend")],
            );
        } else {
            panel.dials(
                ui,
                &[
                    Dial::new(AMOUNT, "Amount"),
                    Dial::new(SPEED, "Speed"),
                    Dial::new(HUMAN, "Human"),
                ],
            );
        }
    }
}

fn controls(ui: &mut Ui, panel: &mut Panel<'_>, view: PitchView, tab: usize) {
    match tab {
        1 => scale_controls(ui, panel, view),
        2 => midi_controls(ui, panel),
        _ => {
            voice_presets(ui, panel);
            panel.dials(
                ui,
                &[
                    Dial::new(LOW, "Low"),
                    Dial::new(HIGH, "High"),
                    Dial::new(SENSITIVITY, "Sensitivity"),
                ],
            );
            switch(ui, panel, SKIP, "Skip sibilants");
        }
    }
}

fn output(ui: &mut Ui, panel: &mut Panel<'_>) {
    switch(ui, panel, PRESERVE, "Preserve formants");
    panel.dials(
        ui,
        &[
            Dial::new(SHIFT, "Shift"),
            Dial::new(MIX, "Dry/Wet"),
            Dial::new(FORMANT, "Formant"),
        ],
    );
}

fn switch(ui: &mut Ui, panel: &mut Panel<'_>, index: usize, label: &str) -> egui::Response {
    let mut on = panel.value(index) >= 0.5;
    let response = ui.checkbox(&mut on, label);
    panel.automation(ui, index, &response);
    if response.changed() {
        panel.set(index, f64::from(on));
    }
    response
}

fn choose(
    ui: &mut Ui,
    panel: &Panel<'_>,
    (id, index): (&'static str, Option<usize>),
    title: &str,
    labels: impl IntoIterator<Item = &'static str>,
    current: Option<usize>,
) -> Option<usize> {
    let mut picked = None;
    let list = ComboBox::from_id_salt(id)
        .height(350.)
        .truncate()
        .selected_text(title)
        .width(ui.available_width().min(116.0))
        .show_ui(ui, |ui| {
            for (i, label) in labels.into_iter().enumerate() {
                if ui.selectable_label(current == Some(i), label).clicked() {
                    picked = Some(i);
                }
            }
        });
    if let Some(index) = index {
        panel.automation(ui, index, &list.response);
    }
    picked
}

fn voice_presets(ui: &mut Ui, panel: &mut Panel<'_>) {
    let lo = 24 + selected(panel, LOW, 72) as u32;
    let hi = 24 + selected(panel, HIGH, 72) as u32;
    let active = VOICES.iter().position(|&(_, a, b)| (lo, hi) == (a, b));
    ui.horizontal_wrapped(|ui| {
        if let Some(i) = choose(
            ui,
            panel,
            ("auto-shift-voice", None),
            active.map_or("Custom detection", |i| VOICES[i].0),
            VOICES.map(|(name, _, _)| name),
            active,
        ) {
            panel.set(LOW, f64::from(VOICES[i].1 - 24) / 72.0);
            panel.set(HIGH, f64::from(VOICES[i].2 - 24) / 72.0);
        }
        ui.label(format!("{}–{}", note_name(lo as i32), note_name(hi as i32)));
    });
}

pub(super) fn learn(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(active) = scope_value(panel.scope, 15) else {
        return;
    };
    let candidate = |offset| {
        let key = scope_value(panel.scope, offset)?;
        let scale = scope_value(panel.scope, offset + 1)?;
        ((0.0..=11.0).contains(&key) && key.fract() == 0.0 && matches!(scale, 1.0 | 2.0))
            .then_some((key, scale))
    };
    let name = |(key, scale): (f32, f32)| {
        format!(
            "{} {}",
            NOTES[key as usize],
            if scale == 1.0 { "major" } else { "minor" }
        )
    };
    let result = |offset| {
        let score = scope_value(panel.scope, offset + 2)?.clamp(0.0, 1.0);
        Some(format!(
            "{} · {:.0}%",
            name(candidate(offset)?),
            score * 100.0
        ))
    };
    if let Some(best) = result(16) {
        // AutoShiftDeviceBody.cs:551
        let label = ui.colored_label(
            role(if active > 0.5 {
                "AccentBright"
            } else {
                "TextSecondary"
            }),
            best,
        );
        if let Some(next) = result(19) {
            label.on_hover_text(format!("Next {next}"));
        }
    }
    if active <= 0.5 {
        if ui
            .button("Learn")
            .on_hover_text("Listen for a key and scale")
            .clicked()
        {
            panel.device_action(1, 1, 0.0);
        }
        return;
    }
    if let Some((key, scale)) = candidate(16) {
        let caption = format!("Use {}", name((key, scale)));
        if ui.button(caption).clicked() {
            let prior = panel.commands.len();
            panel.set(KEY, f64::from(key) / 11.0);
            panel.set(SCALE, f64::from(scale) * 0.25);
            panel.set(CUSTOM, 0.0);
            if panel.value(SOURCE) < 0.25 {
                panel.set(SOURCE, 0.5);
            }
            // A parameter edit installs a new processor with Learn already off.
            if panel.commands.len() == prior {
                panel.device_action(1, 2, 0.0);
            }
        }
    } else {
        ui.colored_label(role("AccentBright"), loc("Listening…"));
    }
    if ui.button(loc("Cancel")).clicked() {
        panel.device_action(1, 2, 0.0);
    }
}

fn scale_controls(ui: &mut Ui, panel: &mut Panel<'_>, view: PitchView) {
    ui.horizontal_wrapped(|ui| {
        let tip = "Use the first Scale on this track, the MIDI source, or another track. Turn off to edit the key and notes.";
        switch(ui, panel, FOLLOW, "Follow Scale").on_hover_text(tip);
        if panel.value(FOLLOW) >= 0.5 {
            let title = match view.source {
                None => "No Scale device".to_owned(),
                Some(s) if s.scale.is_none() => "Empty Scale".to_owned(),
                Some(s) => super::super::track_name(&panel.session.document().manifest()["tracks"][s.track], s.track),
            };
            ui.add(egui::Label::new(title).truncate());
        }
    });
    pitch_choices(ui, panel, view);
    let source = selected(panel, SOURCE, 2);
    ui.horizontal_wrapped(|ui| {
        for (i, title) in ["Auto", "Manual", "MIDI"].into_iter().enumerate() {
            let button = ui.selectable_label(i == source, title);
            panel.automation(ui, SOURCE, &button);
            if button.clicked() {
                if source == 0
                    && i == 1
                    && panel.value(CUSTOM) < 0.5
                    && view.source.and_then(|s| s.scale).is_none()
                    && let Some((live_key, live_scale)) =
                        ndms_effects::auto_shift_live_key(panel.scope)
                {
                    let stored_scale = selected(panel, SCALE, 4);
                    if stored_scale != 0 {
                        if live_key != selected(panel, KEY, 11) {
                            panel.set(KEY, live_key as f64 / 11.0);
                        }
                        if matches!(stored_scale, 1 | 2)
                            && matches!(live_scale, 1 | 2)
                            && live_scale != stored_scale
                        {
                            panel.set(SCALE, live_scale as f64 * 0.25);
                        }
                    }
                }
                panel.set(SOURCE, i as f64 / 2.0);
            }
        }
    });
}

fn pitch_choices(ui: &mut Ui, panel: &mut Panel<'_>, PitchView { key, mask, source }: PitchView) {
    let custom = panel.value(CUSTOM) >= 0.5;
    let active = PRESETS
        .iter()
        .chain(&MODES)
        .position(|&(_, preset)| rotate(preset, key as i32) == mask);
    ui.add_enabled_ui(source.and_then(|s| s.scale).is_none(), |ui| {
        ui.columns(2, |columns| {
            if let Some(next) = choose(
                &mut columns[0],
                panel,
                ("auto-shift-key", Some(KEY)),
                NOTES[key],
                NOTES,
                Some(key),
            ) {
                if custom && next != key {
                    set_custom(panel, rotate(mask, next as i32 - key as i32));
                }
                panel.set(KEY, next as f64 / 11.0);
                if selected(panel, SOURCE, 2) == 0 {
                    panel.set(SOURCE, 0.5);
                }
            }

            let scales = PRESETS
                .iter()
                .chain(&MODES)
                .map(|&(name, _)| name)
                .chain(["Custom"]);
            if let Some(i) = choose(
                &mut columns[1],
                panel,
                ("auto-shift-scale", Some(SCALE)),
                active
                    .and_then(|i| scales.clone().nth(i))
                    .unwrap_or("Custom"),
                scales,
                active,
            ) {
                if i == PRESETS.len() + MODES.len() {
                    set_custom(panel, mask);
                } else if let Some(&(_, preset)) =
                    i.checked_sub(PRESETS.len()).and_then(|i| MODES.get(i))
                {
                    set_custom(panel, rotate(preset, key as i32));
                } else {
                    panel.set(SCALE, i as f64 / 4.0);
                    panel.set(CUSTOM, 0.0);
                }
            }
        });
    });
}

fn midi_controls(ui: &mut Ui, panel: &mut Panel<'_>) {
    if scope_value(panel.scope, 14).is_some_and(|v| v >= 0.5) && panel.value(SOURCE) >= 0.75 {
        if let Some(note) = scope_value(panel.scope, 11).filter(|n| (0.0..=127.0).contains(n)) {
            let vel = scope_value(panel.scope, 12).unwrap_or_default();
            let held = scope_value(panel.scope, 13).unwrap_or_default();
            ui.label(format!(
                "{} · velocity {vel:.0} · {held:.0} held",
                note_name(note as i32)
            ));
        } else {
            ui.weak(loc("No note held"));
        }
    }
    if let Some(track) = panel.key_owner() {
        let label = ui.label(loc("MIDI from"));
        if let Some(command) = super::super::sidechain::effect(
            ui,
            panel.session,
            track,
            panel.card.id,
            panel.card.slot,
            panel.card.value,
            (label.id, "No source"),
        ) {
            if matches!(
                command,
                ndms_session::Command::SetDeviceSidechain {
                    source: Some(_),
                    ..
                }
            ) {
                panel.set(SOURCE, 1.);
            }
            panel.commands.push(command);
        }
    }
    ui.horizontal_wrapped(|ui| {
        let enabled = selected(panel, SOURCE, 2) == 2;
        let button = ui
            .selectable_label(enabled, "MIDI source")
            .on_hover_text("Use notes from the selected sidechain track");
        panel.automation(ui, SOURCE, &button);
        if button.clicked() {
            panel.set(SOURCE, if enabled { 0.5 } else { 1.0 });
        }
        let scale = panel.value(MIDI_MODE) >= 0.5;
        for (active, value, title) in [(!scale, 0.0, "Note target"), (scale, 1.0, "Scale target")] {
            let button = ui.selectable_label(active, title);
            panel.automation(ui, MIDI_MODE, &button);
            if button.clicked() {
                panel.set(MIDI_MODE, value);
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        for (index, label) in [(LATCH, "Latch"), (OCTAVE, "Oct lock"), (BEND, "Pitch bend")] {
            switch(ui, panel, index, label);
        }
    });
}

fn histogram(ui: &mut Ui, panel: &mut Panel<'_>, key: usize, mask: u16) {
    let Some(plot) = panel.plot(ui, 104.0, "Select a pitch class to edit the scale") else {
        return;
    };
    let rect = plot.rect.shrink(3.0);
    let w = rect.width() / 12.0;
    panel.automation(ui, CUSTOM, &plot.response);
    if let Some(g) = plot.gesture
        && g.commit
        && rect.contains(g.start)
        && rect.contains(g.at)
    {
        toggle_note(
            panel,
            mask,
            (((g.start.x - rect.left()) / w) as usize).min(11),
        );
    }
    let painter = ui.painter().with_clip_rect(rect);
    for (i, name) in NOTES.into_iter().enumerate() {
        let x = rect.left() + w * (i as f32 + 0.5);
        let selected = mask & (1 << i) != 0;
        // AutoShiftViews.cs:268-269
        let sung = scope_value(panel.scope, HISTOGRAM + i).is_some_and(|l| l > 0.08);
        let color = if i == key && selected {
            role("VizInk")
        } else if selected {
            role("VizInk").gamma_multiply_u8(0x8C)
        } else if sung {
            role("TextTertiary")
        } else {
            role("BorderDefault")
        };
        let base = rect.bottom() - 18.0;
        if selected {
            painter.hline(x - w * 0.35..=x + w * 0.35, base, Stroke::new(1.0, color));
        }
        if let Some(level) = scope_value(panel.scope, HISTOGRAM + i).filter(|l| *l > 0.0) {
            let height = (base - rect.top()) * level.clamp(0.0, 1.0);
            painter.rect_filled(
                Rect::from_min_max(
                    egui::pos2(x - w * 0.32, base - height),
                    egui::pos2(x + w * 0.32, base),
                ),
                1.0,
                color,
            );
        }
        if w >= 14.0 {
            painter.text(
                egui::pos2(x, rect.bottom() - 2.0),
                Align2::CENTER_BOTTOM,
                name,
                FontId::monospace(9.0),
                // AutoShiftDeviceBody.cs:501
                role(if selected {
                    "AccentBright"
                } else if sung {
                    "TextSecondary"
                } else {
                    "TextDisabled"
                }),
            );
        }
    }
    ui.horizontal_wrapped(|ui| {
        for (i, name) in NOTES.into_iter().enumerate() {
            let button = ui.selectable_label(mask & (1 << i) != 0, name);
            panel.automation(ui, NOTE_C + i, &button);
            if button.clicked() {
                toggle_note(panel, mask, i);
            }
        }
    });
    if let Some(in_scale) = scope_value(panel.scope, 22)
        .filter(|_| scope_value(panel.scope, 23).is_some_and(|sec| sec > 0.3))
    {
        ui.label(format!("{:.0}% in scale", in_scale * 100.0));
    }
}

fn lanes(center: i32, mask: u16) -> [i32; 7] {
    let mask = if mask.count_ones() < 5 { 0xfff } else { mask };
    let contains = |note: i32| mask & (1 << note.rem_euclid(12)) != 0;
    let anchor = (0..12)
        .flat_map(|n| [center - n, center + n])
        .find(|&m| contains(m))
        .unwrap_or(center);
    let mut lanes = [anchor; 7];
    for (lane, note) in lanes[..3]
        .iter_mut()
        .rev()
        .zip((anchor + 1..).filter(|&n| contains(n)))
    {
        *lane = note;
    }
    for (lane, note) in lanes[4..]
        .iter_mut()
        .zip((anchor - 24..anchor).rev().filter(|&n| contains(n)))
    {
        *lane = note;
    }
    lanes
}

fn trace(ui: &mut Ui, panel: &Panel<'_>, mask: u16, midi: bool) {
    let scope = panel.scope;
    let target = scope_value(scope, 1).filter(|&note| valid_pitch(note));
    let history = |offset| scope.get(offset..offset + HISTORY).unwrap_or_default();
    let after = history(CORRECTED);
    let midi_notes = history(MIDI);
    let middle = target
        .or_else(|| after.iter().rev().copied().find(|&n| valid_pitch(n)))
        .or_else(|| midi_notes.iter().rev().copied().find(|&n| valid_pitch(n)))
        .unwrap_or(60.0)
        .round() as i32;
    let (lanes, target_note) = (lanes(middle, mask), target.map(|n| n.round() as i32));

    let Some(plot) = panel.plot(
        ui,
        116.0,
        if midi {
            "MIDI pitch trace"
        } else {
            "Correction pitch trace"
        },
    ) else {
        return;
    };
    let rect = plot.rect.shrink(2.0);
    let lane_height = rect.height() / lanes.len() as f32;
    let center_y = |index: usize| rect.top() + (index as f32 + 0.5) * lane_height;
    let pitch_y = |note: f32| {
        let i = lanes
            .windows(2)
            .position(|pair| note >= pair[1] as f32)
            .unwrap_or(lanes.len() - 2);
        let fraction = (lanes[i] as f32 - note) / (lanes[i] - lanes[i + 1]) as f32;
        center_y(i) + fraction * lane_height
    };
    let label_space = if rect.width() >= 70.0 { 28.0 } else { 0.0 };
    let x0 = rect.left() + label_space;
    let x = |i: usize| egui::lerp(x0..=rect.right() - 2.0, i as f32 / (HISTORY - 1) as f32);

    let painter = ui.painter().with_clip_rect(rect);
    // AutoShiftViews.cs:143,150,199
    let accent = role("Accent");
    for (i, note) in lanes.into_iter().enumerate() {
        let at = center_y(i);
        let targeted = target_note == Some(note);
        if targeted {
            painter.rect_filled(
                Rect::from_min_max(
                    egui::pos2(rect.left(), at - lane_height / 2.0),
                    egui::pos2(rect.right(), at + lane_height / 2.0),
                ),
                0.0,
                accent.gamma_multiply_u8(0x14),
            );
        }
        painter.hline(
            rect.x_range(),
            at,
            Stroke::new(
                1.0,
                if targeted {
                    accent.gamma_multiply_u8(0x40)
                } else {
                    role("VizGrid")
                },
            ),
        );
        if label_space > 0.0 {
            painter.text(
                egui::pos2(rect.left() + 3.0, at),
                Align2::LEFT_CENTER,
                note_name(note),
                FontId::monospace(9.0),
                if targeted {
                    role("AccentBright")
                } else {
                    role("TextAxis")
                },
            );
        }
    }
    for i in 1..4 {
        painter.vline(
            x(i * HISTORY / 4),
            rect.y_range(),
            Stroke::new(1.0, role("VizGrid")),
        );
    }

    if midi {
        let mut start = 0;
        while start < midi_notes.len() {
            let note = midi_notes[start];
            if !valid_pitch(note) {
                start += 1;
                continue;
            }
            let len = midi_notes[start..]
                .iter()
                .take_while(|&&value| value.round() == note.round())
                .count();
            let x1 = x(start);
            let x2 = x(start + len - 1).max(x1 + 2.0);
            let y = pitch_y(note.round());
            painter.rect_filled(
                Rect::from_min_max(egui::pos2(x1, y - 4.0), egui::pos2(x2, y + 4.0)),
                1.5,
                // AutoShiftViews.cs:166-168
                if start + len == midi_notes.len() {
                    accent.gamma_multiply_u8(0x4C)
                } else {
                    role("VizInk").gamma_multiply_u8(0x2E)
                },
            );
            start += len;
        }
    }
    // AutoShiftViews.cs:174-191
    let dot = role("TextTertiary");
    let line = role("VizInk");
    for (i, &note) in history(DETECTED).iter().enumerate().step_by(2) {
        if valid_pitch(note) {
            painter.circle_filled(egui::pos2(x(i), pitch_y(note)), 1.2, dot);
        }
    }
    for (i, pair) in after.windows(2).enumerate() {
        if pair.iter().copied().all(valid_pitch) {
            painter.line_segment(
                [
                    egui::pos2(x(i), pitch_y(pair[0])),
                    egui::pos2(x(i + 1), pitch_y(pair[1])),
                ],
                Stroke::new(1.5, line),
            );
        }
    }
    if let Some(&note) = after.last().filter(|&&note| valid_pitch(note)) {
        painter.circle_filled(egui::pos2(x(HISTORY - 1), pitch_y(note)), 2.5, line);
    }
    if let Some(seconds) = scope_value(scope, 24).filter(|&s| s > 0.0)
        && rect.width() >= 100.0
    {
        painter.text(
            rect.right_bottom() - egui::vec2(3.0, 2.0),
            Align2::RIGHT_BOTTOM,
            format!("{seconds:.1} s"),
            FontId::monospace(9.0),
            role("TextAxis"),
        );
    }

    if let Some(input) = scope_value(scope, 0).filter(|&n| valid_pitch(n))
        && scope_value(scope, 6).is_some_and(|v| v > 0.5)
    {
        ui.horizontal_wrapped(|ui| {
            let cents = (input - input.round()) * 100.0;
            ui.colored_label(
                role("TextTertiary"),
                format!("Input {} {cents:+.0} ¢", note_name(input.round() as i32)),
            );
            if let Some(note) = target_note {
                ui.colored_label(role("AccentBright"), format!("Target {}", note_name(note)));
            }
            if let Some(output) = scope_value(scope, 2).filter(|&n| valid_pitch(n)) {
                ui.label(format!("Output {}", note_name(output.round() as i32)));
            }
            if let Some(cents) = scope_value(scope, 3) {
                ui.label(format!("Correction {cents:+.0} ¢"));
            }
        });
    } else if scope_value(scope, 7).is_some_and(|s| s > 0.5) {
        ui.label("Sibilant");
    } else if midi && let Some(note) = scope_value(scope, 11).filter(|n| (0.0..=127.0).contains(n))
    {
        ui.label(format!("MIDI note {}", note_name(note as i32)));
    } else {
        ui.label(if scope.len() < TELEMETRY {
            "No live pitch data"
        } else {
            "No detected pitch"
        });
    }
}

#[cfg(test)]
pub(super) mod tests {
    use eframe::egui::{Context, Event, FullOutput, Pos2};
    use ndms_session::{Command, ProjectSession};

    use super::super::{
        Request,
        tests::{button, frame, plot, scope_frame, session},
    };
    use super::*;
    use crate::devices_editor::tests as editor;

    pub(in crate::devices_editor::effect_panel) fn narrow_frame(
        ctx: &Context,
        song: &ProjectSession,
        scope: &[f32],
    ) -> FullOutput {
        let draw = match song.document().manifest()["tracks"][0]["devices"][0]["builtinKind"]
            .as_u64()
            .unwrap()
        {
            10 => show,
            30 => super::super::shifter::show,
            _ => unreachable!(),
        };
        let (frame, commands, request) = scope_frame(ctx, song, scope, 248.0, 1.0, vec![], draw);
        assert!(commands.is_empty() && request.is_none());
        frame
    }

    fn click(ctx: &Context, song: &ProjectSession, at: Pos2) -> Vec<Command> {
        frame(
            ctx,
            song,
            vec![Event::PointerMoved(at), button(at, true), button(at, false)],
        )
        .1
    }

    #[test]
    fn auto_shift_starts_on_the_midi_tab_for_a_midi_source() {
        let ctx = editor::test_context();
        let mut song = session(10);
        let track = song.track_id(0).unwrap();
        let device = song
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: SOURCE,
                value: 1.0,
            }],
        )
        .unwrap();
        let (first, _) = frame(&ctx, &song, vec![]);
        editor::text_position(&first.shapes, "Note target");
        let trace = editor::text_position(&first.shapes, "Trace");
        assert!(click(&ctx, &song, trace).is_empty());
        let (switched, _) = frame(&ctx, &song, vec![]);
        assert!(editor::find_text_position(&switched.shapes, "Note target").is_none());
    }

    #[test]
    fn auto_shift_observer_displays_the_key_of_a_synthetic_tone() {
        use ndms_effects::{Effect, ProcessContext};
        let ctx = editor::test_context();
        let mut song = session(10);
        let before = song.document().manifest().clone();
        let mut effect =
            Effect::prepare(&serde_json::json!({"builtinKind":10}), 48_000, 1024).unwrap();
        let observer = effect.enable_observation().unwrap();
        assert!(effect.device_action(1, 1, 0.));
        for block in 0..48 {
            let start_frame = block * 1024;
            let mut frames: [[f32; 2]; 1024] = std::array::from_fn(|i| {
                let phase =
                    (start_frame + i as u64) as f64 * std::f64::consts::TAU * 440. / 48_000.;
                [0.3 * phase.sin() as f32; 2]
            });
            effect.process(
                &mut frames,
                ProcessContext {
                    start_frame,
                    beat: 0.,
                    bpm: 120.,
                    playing: true,
                    beats_per_bar: 4.,
                    sidechain: None,
                },
            );
        }
        let mut scope = [0.0; ndms_effects::EFFECT_SCOPE_CAPACITY];
        assert!(observer.read_desktop_scope(&mut scope) >= 22);
        assert_eq!(scope[16], 9.);
        assert!(scope[18] > 0. && scope[18] >= scope[21]);
        let render = |song: &ProjectSession, events| {
            super::super::tests::frame_with_live(
                &ctx,
                song,
                events,
                330.,
                Some((48_000., &observer)),
            )
        };
        let (output, _) = render(&song, vec![]);
        let scale = if scope[17] == 1.0 { "major" } else { "minor" };
        editor::text_position(
            &output.shapes,
            &format!("A {scale} · {:.0}%", scope[18] * 100.),
        );
        let at = editor::text_position(&output.shapes, &format!("Use A {scale}"));
        let (_, commands) = render(
            &song,
            vec![Event::PointerMoved(at), button(at, true), button(at, false)],
        );
        song.apply(song.stamp(), &commands).unwrap();
        let after = song.document().manifest().clone();
        assert_ne!(before, after);
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), before);
        song.redo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), after);
        let reopened = super::super::tests::reopen(&song);
        assert_eq!(
            reopened.document().manifest()["tracks"][0]["devices"][0],
            after["tracks"][0]["devices"][0]
        );
    }

    #[test]
    fn auto_shift_switching_auto_to_manual_keeps_detected_key_through_save_and_undo() {
        use ndms_effects::{Effect, ProcessContext};
        let ctx = editor::test_context();
        let mut song = session(10);
        let device = song
            .device_id(
                song.track_id(0).unwrap(),
                ndms_session::DeviceKind::Audio,
                0,
            )
            .unwrap();
        // Start in Auto mode (SOURCE = 0.0), C Major.
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: SOURCE,
                value: 0.0,
            }],
        )
        .unwrap();
        let before = song.document().manifest().clone();

        let mut effect = Effect::prepare(
            &serde_json::json!({
                "builtinKind": 10,
                "params": [0.0, 0.25, 1.0, 0.15, 0.5, 1.0, 0.3636, 0.0, 0.0]
            }),
            48_000,
            1024,
        )
        .unwrap();
        let observer = effect.enable_observation().unwrap();
        let notes = [
            440.0_f64, 493.883_30, 554.365_26, 587.329_54, 659.255_11, 739.988_85, 830.609_40,
        ]; // A Major
        for block in 0..220 {
            let start_frame = block * 1024;
            let hz = notes[(block as usize / 4) % notes.len()];
            let mut frames: [[f32; 2]; 1024] = std::array::from_fn(|i| {
                let phase = (start_frame + i as u64) as f64 * std::f64::consts::TAU * hz / 48_000.;
                [0.35 * phase.sin() as f32; 2]
            });
            effect.process(
                &mut frames,
                ProcessContext {
                    start_frame,
                    beat: 0.,
                    bpm: 120.,
                    playing: true,
                    beats_per_bar: 4.,
                    sidechain: None,
                },
            );
        }

        let render = |song: &ProjectSession, events| {
            super::super::tests::frame_with_live(
                &ctx,
                song,
                events,
                500.,
                Some((48_000., &observer)),
            )
        };
        let (output, _) = render(&song, vec![]);
        let scale_tab = editor::text_position(&output.shapes, "Scale");
        let (scale_view, _) = render(
            &song,
            vec![
                Event::PointerMoved(scale_tab),
                button(scale_tab, true),
                button(scale_tab, false),
            ],
        );
        let manual = editor::text_position(&scale_view.shapes, "Manual");
        let (_, commands) = render(
            &song,
            vec![
                Event::PointerMoved(manual),
                button(manual, true),
                button(manual, false),
            ],
        );
        song.apply(song.stamp(), &commands).unwrap();
        let after = song.document().manifest().clone();
        let params = after["tracks"][0]["devices"][0]["params"]
            .as_array()
            .unwrap();
        assert!(
            (params[KEY].as_f64().unwrap() - 9.0 / 11.0).abs() < 1e-5,
            "expected Key=A after Auto->Manual, got {:?}",
            params[KEY]
        );
        assert_eq!(params[SCALE].as_f64().unwrap(), 0.25); // Major
        assert_eq!(params[SOURCE].as_f64().unwrap(), 0.5); // Manual

        // Save / reload preserves detected key and Manual mode.
        let reopened = super::super::tests::reopen(&song);
        assert_eq!(
            reopened.document().manifest()["tracks"][0]["devices"][0],
            after["tracks"][0]["devices"][0]
        );

        // Undo / Redo restores before and after cleanly.
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), before);
        song.redo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), after);
    }

    #[test]
    fn learned_key_shows_match_and_the_runner_up_even_after_stopping() {
        let ctx = editor::test_context();
        let song = session(10);
        let mut scope = [0.0; 22];
        scope[15..].copy_from_slice(&[1.0, 9.0, 2.0, 0.872, 0.0, 1.0, 0.711]);
        let render = |scope: &[f32], time, events| {
            let (frame, edits, request) =
                scope_frame(&ctx, &song, scope, 248.0, time, events, learn);
            assert!(edits.is_empty() && request.is_none());
            frame
        };
        let first = render(&scope, 1.0, vec![]);
        let at = editor::text_position(&first.shapes, "A minor · 87%");
        render(&scope, 1.2, vec![Event::PointerMoved(at)]);
        render(&scope, 2.0, vec![]);
        let hover = render(&scope, 2.1, vec![]);
        editor::text_position(&hover.shapes, "Next C major · 71%");
        scope[15] = 0.0;
        let stopped = render(&scope, 2.2, vec![Event::PointerGone]);
        editor::text_position(&stopped.shapes, "A minor · 87%");
        editor::text_position(&stopped.shapes, "Learn");
        scope[18] = f32::NAN;
        let invalid = render(&scope, 2.3, vec![]);
        assert!(editor::find_text_position(&invalid.shapes, "A minor · 87%").is_none());
    }

    #[test]
    fn learning_a_key_sends_one_stop_or_commits_the_new_scale() {
        let ctx = editor::test_context();
        let mut song = session(10);
        let mut scope = [0.0; 18];
        let press = |song: &ProjectSession, data: &[f32], name| {
            super::super::tests::click_scope(&ctx, song, data, learn, name)
        };
        let stop = |request| {
            matches!(
                request,
                Some(Request::DeviceAction(ndms_effects::DeviceAction {
                    id: 1,
                    index: 2,
                    ..
                }))
            )
        };
        let (commands, start) = press(&song, &scope, "Learn");
        assert!(commands.is_empty());
        assert!(matches!(
            start,
            Some(Request::DeviceAction(ndms_effects::DeviceAction {
                id: 1,
                index: 1,
                ..
            }))
        ));
        scope[15] = 1.0;
        let (commands, cancel) = press(&song, &scope, "Cancel");
        assert!(commands.is_empty() && stop(cancel));
        scope[16..].copy_from_slice(&[9.0, 2.0]);
        let (commands, request) = press(&song, &scope, "Use A minor");
        assert!(request.is_none());
        assert!(commands.iter().any(|c| matches!(c, Command::SetDeviceParameter{index:KEY,value,..} if (*value-9.0/11.0).abs()<1e-6)));
        song.apply(song.stamp(), &commands).unwrap();
        let (commands, same) = press(&song, &scope, "Use A minor");
        assert!(commands.is_empty() && stop(same));
        song.undo(song.stamp()).unwrap();
        assert!(!song.can_undo());
    }

    /// AutoShift.cpp:745-770 writes the key that Auto follows into the saved controls.
    #[test]
    fn the_key_that_auto_follows_stays_when_the_source_turns_manual() {
        let ctx = editor::test_context();
        let mut song = session(10);
        let device = song
            .device_id(
                song.track_id(0).unwrap(),
                ndms_session::DeviceKind::Audio,
                0,
            )
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: SOURCE,
                value: 0.0,
            }],
        )
        .unwrap();
        let old = song.document().manifest().clone();
        let source = |ui: &mut Ui, panel: &mut Panel<'_>| {
            let view = pitches(panel);
            scale_controls(ui, panel, view);
        };
        let press = |song: &ProjectSession, scope: &[f32]| {
            let (edits, request) =
                super::super::tests::click_scope(&ctx, song, scope, source, "Manual");
            assert!(request.is_none());
            edits
        };
        // D minor was heard.
        let mut scope = [0.0; 28];
        scope[26] = f32::from(rotate(0x5ad, 2));
        scope[27] = 2.0;
        let edits = press(&song, &scope);
        song.apply(song.stamp(), &edits).unwrap();
        let params = &song.document().manifest()["tracks"][0]["devices"][0]["params"];
        assert!((params[KEY].as_f64().unwrap() - 2.0 / 11.0).abs() < 1e-6);
        assert_eq!(params[SCALE], 0.5);
        assert_eq!(params[SOURCE], 0.5);
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), old);
        // Without a live key only the source changes.
        assert_eq!(press(&song, &[]).len(), 1);
    }

    #[test]
    fn auto_shift_histogram_edits_the_mask_with_one_undo_and_rejects_stale_click() {
        let ctx = editor::test_context();
        let mut song = session(10);
        let old = song.document().manifest().clone();
        let scale = editor::text_position(&frame(&ctx, &song, vec![]).0.shapes, "Scale");
        assert!(click(&ctx, &song, scale).is_empty());
        let graph = plot(&frame(&ctx, &song, vec![]).0).shrink(3.0);
        let c_sharp = egui::pos2(graph.left() + graph.width() / 8.0, graph.center().y);
        let edits = click(&ctx, &song, c_sharp);
        assert!(edits.iter().any(|cmd| matches!(
            cmd,
            Command::SetDeviceParameter {
                index: 19,
                value: 1.0,
                ..
            }
        )));
        assert!(edits.iter().any(|cmd| matches!(
            cmd,
            Command::SetDeviceParameter {
                index: CUSTOM,
                value: 1.0,
                ..
            }
        )));
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), old);

        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(c_sharp), button(c_sharp, true)],
        );
        song.apply(song.stamp(), &edits).unwrap();
        assert!(
            frame(&ctx, &song, vec![button(c_sharp, false)])
                .1
                .is_empty()
        );
    }

    #[test]
    fn auto_shift_compact_view_persists_without_changing_the_pitch_parameters() {
        let ctx = editor::test_context();
        let mut song = session(10);
        let old = song.document().manifest().clone();
        let expanded = frame(&ctx, &song, vec![]).0;
        editor::text_position(&expanded.shapes, "MIDI");
        let device = song
            .device_id(
                song.track_id(0).unwrap(),
                ndms_session::DeviceKind::Audio,
                0,
            )
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 36,
                value: 1.,
            }],
        )
        .unwrap();
        let saved = super::super::tests::reopen(&song);
        let small = frame(&ctx, &saved, vec![]).0;
        assert!(editor::find_text_position(&small.shapes, "Trace").is_none());
        for name in ["C", "Major", "Amount", "Speed", "Human", "Dry/Wet"] {
            editor::text_position(&small.shapes, name);
        }
        assert!(plot(&small).width() <= 260.);
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &old);
    }

    #[test]
    fn auto_shift_scale_bounds_and_pitch_trace_handle_missing_scope() {
        assert_eq!(lanes(68, rotate(0xab5, 0)), [72, 71, 69, 67, 65, 64, 62]);
        assert_eq!(lanes(60, 1), [63, 62, 61, 60, 59, 58, 57]);

        let ctx = editor::test_context();
        let song = session(10);
        let out = narrow_frame(&ctx, &song, &[0.0; 4]);
        editor::text_position(&out.shapes, "No live pitch data");

        let mut scope = [0.0; 1196];
        scope[..7].copy_from_slice(&[69.2, 71.0, 70.9, 180.0, 0.9, 445.0, 1.0]);
        scope[DETECTED + HISTORY - 1] = 69.2;
        scope[CORRECTED + HISTORY - 1] = 70.9;
        let out = narrow_frame(&ctx, &song, &scope);
        editor::text_position(&out.shapes, "Input A4 +20 ¢");
        editor::text_position(&out.shapes, "Target B4");
        editor::text_position(&out.shapes, "Output B4");
    }

    fn select(ctx: &Context, song: &ProjectSession, label: &str) -> Vec<Command> {
        let output = frame(ctx, song, vec![]).0;
        click(ctx, song, editor::text_position(&output.shapes, label))
    }

    #[test]
    fn auto_shift_follow_shows_the_source_and_switches_to_midi_with_one_undo() {
        let ctx = editor::test_context();
        let manifest = serde_json::json!({
            "formatVersion":39,"tracks":[
                {"type":0,"name":"Lead","devices":[{"builtinKind":10}]},
                {"type":0,"name":"Audio only"},
                {"type":1,"name":"Guide","instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[2,3]}]}
            ]
        });
        let mut song = ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(manifest)
                .unwrap(),
        );
        let initial = song.document().manifest().clone();
        assert!(select(&ctx, &song, "Scale").is_empty());
        let commands = select(&ctx, &song, "Follow Scale");
        song.apply(song.stamp(), &commands).unwrap();
        let followed = song.document().manifest().clone();
        let labels = frame(&ctx, &song, vec![]).0;
        for label in ["D", "Dorian", "Guide"] {
            editor::text_position(&labels.shapes, label);
        }
        assert!(select(&ctx, &song, "MIDI").is_empty());
        assert!(select(&ctx, &song, "No source").is_empty());
        let popup = frame(&ctx, &song, vec![]).0;
        for label in ["Lead", "Audio only"] {
            assert!(editor::find_text_position(&popup.shapes, label).is_none());
        }
        let commands = select(&ctx, &song, "Guide");
        song.apply(song.stamp(), &commands).unwrap();
        let routed = song.document().manifest().clone();
        let fx = &routed["tracks"][0]["devices"][0];
        assert_eq!(fx["sidechainSource"], 2);
        assert_eq!(fx["params"][SOURCE], 1.);
        assert_eq!(fx["params"][9], 1.);
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &followed);
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &initial);
        song.redo(song.stamp()).unwrap();
        song.redo(song.stamp()).unwrap();
        let loaded = super::super::tests::reopen(&song);
        assert_eq!(loaded.document().manifest()["tracks"], routed["tracks"]);
        let ctx = editor::test_context();
        let labels = frame(&ctx, &loaded, vec![]).0;
        editor::text_position(&labels.shapes, "Guide");
        editor::text_position(&labels.shapes, "Scale target");
    }

    #[test]
    fn auto_shift_detect_and_missing_scale_are_editable_without_an_observer() {
        let ctx = editor::test_context();
        let mut song = session(10);
        let controls = frame(&ctx, &song, vec![]).0;
        for label in ["Low", "High", "Sensitivity"] {
            editor::text_position(&controls.shapes, label);
        }
        let commands = select(&ctx, &song, "Skip sibilants");
        song.apply(song.stamp(), &commands).unwrap();
        assert!(select(&ctx, &song, "Scale").is_empty());
        let commands = select(&ctx, &song, "Follow Scale");
        song.apply(song.stamp(), &commands).unwrap();
        editor::text_position(&frame(&ctx, &song, vec![]).0.shapes, "No Scale device");
        let p = &song.document().manifest()["tracks"][0]["devices"][0]["params"];
        assert_eq!(p[16], 1.);
        assert_eq!(p[9], 1.);
        assert!(select(&ctx, &song, "Major").is_empty());
        let commands = select(&ctx, &song, "Custom");
        song.apply(song.stamp(), &commands).unwrap();
        assert_eq!(
            song.document().manifest()["tracks"][0]["devices"][0]["params"][CUSTOM],
            1.
        );
    }

    #[test]
    fn auto_shift_voice_and_mode_menus_commit_atomic_edits() {
        let mut song = session(10);
        // A menu choice may leave trailing default parameters implicit.
        let values = |song: &ProjectSession| {
            ndms_session::preset::capture(
                song,
                song.track_id(0).unwrap(),
                ndms_session::DeviceKind::Audio,
                0,
            )
            .unwrap()
            .1
        };
        let initial = song.document().manifest().clone();
        for (name, lo, hi) in [
            ("Voice · soprano", 57, 88),
            ("Voice · alto", 52, 84),
            ("Voice · tenor", 45, 76),
            ("Voice · baritone", 40, 69),
            ("Voice · bass", 36, 64),
            ("Instrument", 28, 96),
        ] {
            let ctx = editor::test_context();
            assert!(select(&ctx, &song, "Voice · all").is_empty());
            let edits = select(&ctx, &song, name);
            song.apply(song.stamp(), &edits).unwrap();
            let p = values(&song);
            for (index, midi) in [(LOW, lo), (HIGH, hi)] {
                assert_eq!((p[index] * 72.).round() as i32 + 24, midi, "{name}");
            }
            song.undo(song.stamp()).unwrap();
            assert_eq!(song.document().manifest(), &initial);
        }
        for (name, relative) in [
            ("Harmonic Minor", 0x9ad),
            ("Melodic Minor", 0xaad),
            ("Dorian", 0x6ad),
            ("Phrygian", 0x5ab),
            ("Lydian", 0xad5),
            ("Mixolydian", 0x6b5),
            ("Blues", 0x4e9),
            ("Whole Tone", 0x555),
        ] {
            let ctx = editor::test_context();
            assert!(select(&ctx, &song, "Scale").is_empty());
            assert!(select(&ctx, &song, "Major").is_empty());
            let edits = select(&ctx, &song, name);
            song.apply(song.stamp(), &edits).unwrap();
            let p = values(&song);
            assert_eq!(p[CUSTOM], 1.);
            for i in 0..12 {
                assert_eq!(p[NOTE_C + i], ((relative >> i) & 1) as f32, "{name} at {i}");
            }
            song.undo(song.stamp()).unwrap();
            assert_eq!(song.document().manifest(), &initial);
        }
    }
}
