// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;

use eframe::egui::{
    self, Align2, CursorIcon, FontId, Key, PointerButton, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, Ui,
};
use ndms_session::Stamp;

use super::{Card, Chain, ControlValue, instrument_control, record_touch};
use crate::{
    browser::{BrowserAudio, ClipSample},
    song::Waveform,
    theme::role,
};

const HEIGHT: f32 = 104.0;

pub(super) struct Display<'a> {
    pub(super) waveform: Option<&'a Waveform>,
    pub(super) grains: &'a [f32],
    pub(super) heads: &'a [f32],
    pub(super) band: Option<f32>,
    pub(super) rate: f64,
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    control: &ControlValue,
    display: Display<'_>,
    takes_samples: bool,
) -> (Option<f64>, Option<PathBuf>) {
    let stamp = chain.session.stamp();
    let position = control.value;
    let (frame, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), HEIGHT),
        Sense::click_and_drag(),
    );
    let plot = frame.shrink2(egui::vec2(5.0, 6.0));
    if !ui.is_rect_visible(frame) || plot.width() <= 0.0 {
        return (None, None);
    }
    let response = response.on_hover_cursor(CursorIcon::ResizeHorizontal);
    if takes_samples {
        ClipSample::drop_on(
            ui,
            frame,
            ndms_session::PreparedSampleTarget::Instrument {
                track: chain.track,
                kind: ndms_session::SampleInstrumentKind::Grain,
            },
        );
    }
    let hover_drop = takes_samples && response.dnd_hover_payload::<BrowserAudio>().is_some();
    let drop = hover_drop
        .then(|| response.dnd_release_payload::<BrowserAudio>())
        .flatten()
        .map(|payload| payload.0.clone());
    let gesture_id = response.id.with("position-stamp");
    let primary = PointerButton::Primary;
    let (pressed, down) = ui.input(|input| {
        (
            input.pointer.primary_pressed(),
            input.pointer.primary_down(),
        )
    });
    let committed = response.clicked_by(primary) || response.drag_stopped_by(primary);
    if pressed
        && (response.is_pointer_button_down_on() || committed)
        && !hover_drop
        && drop.is_none()
    {
        ui.data_mut(|data| data.insert_temp(gesture_id, stamp));
    }
    let owns = ui.data(|data| data.get_temp::<Stamp>(gesture_id)) == Some(stamp);
    let pointer_position = (owns && (down || committed) && drop.is_none())
        .then(|| response.interact_pointer_pos())
        .flatten()
        .map(|pos| f64::from(((pos.x - plot.left()) / plot.width()).clamp(0.0, 1.0)));
    if committed || !down {
        ui.data_mut(|data| data.remove::<Stamp>(gesture_id));
    }
    let keyboard = if response.has_focus() {
        ui.input_mut(|input| {
            let mods = input.modifiers;
            if input.consume_key(mods, Key::ArrowLeft) {
                Some((position - 0.01).max(0.0))
            } else if input.consume_key(mods, Key::ArrowRight) {
                Some((position + 0.01).min(1.0))
            } else {
                None
            }
        })
    } else {
        None
    };
    let selected = if owns && response.double_clicked_by(primary) {
        Some(control.default)
    } else {
        keyboard.or(pointer_position)
    };
    let visual = selected.unwrap_or(position);
    response.widget_info(|| {
        egui::WidgetInfo::slider(response.enabled(), visual, "Grain read position")
    });
    let dragging = pointer_position.is_some() && !committed;
    paint(
        ui,
        frame,
        plot,
        (visual as f32, dragging),
        display,
        hover_drop,
    );
    instrument_control(ui, &response, card, chain, control.index);
    if pointer_position.is_some() {
        record_touch(ui, card, chain, control.index, Some((visual, committed)));
    }
    response.on_hover_text(if takes_samples {
        "Drag to move Position · double-click to reset · drop a sample to load it"
    } else {
        "Drag to move Position · double-click to reset"
    });
    let edit = selected.filter(|value| {
        (committed || keyboard.is_some()) && (value - position).abs() > f64::from(f32::EPSILON)
    });
    (edit, drop)
}

fn paint(
    ui: &Ui,
    frame: Rect,
    plot: Rect,
    (position, dragging): (f32, bool),
    display: Display<'_>,
    hover_drop: bool,
) {
    let painter = ui.painter();
    // GrainWaveViz.cs:26-187.
    painter.rect(
        frame,
        3,
        role("BgSunken"),
        Stroke::new(1.0, role("GraphBorder")),
        StrokeKind::Inside,
    );
    let painter = painter.with_clip_rect(frame);
    let x_at = |fraction| plot.left() + plot.width() * fraction;
    let x = x_at(position);
    let middle = plot.center().y;
    let amplitude = (plot.height() * 0.5 - 11.0).max(0.0);
    if let Some(band) = display.band.filter(|value| *value > 0.0) {
        painter.rect_filled(
            Rect::from_x_y_ranges(
                x_at((position - band).max(0.0))..=x_at((position + band).min(1.0)),
                plot.y_range(),
            ),
            0,
            role("VizInk").gamma_multiply_u8(0x20),
        );
    }
    painter.hline(plot.x_range(), middle, Stroke::new(1.0, role("GridBar")));
    if let Some(wave) = display
        .waveform
        .filter(|wave| wave.frames > 0 && wave.sample_rate > 0)
    {
        let length = wave.frames as f64 / f64::from(wave.sample_rate);
        let divisions = if plot.width() >= 260.0 { 4 } else { 2 };
        for tick in 1..divisions {
            let fraction = tick as f32 / divisions as f32;
            let grid_x = x_at(fraction);
            painter.vline(grid_x, plot.y_range(), Stroke::new(1.0, role("VizGrid")));
            painter.text(
                egui::pos2(grid_x - 3.0, plot.bottom()),
                Align2::RIGHT_BOTTOM,
                format!("{:.2} s", length * f64::from(fraction)),
                FontId::monospace(9.0),
                role("TextAxis"),
            );
        }
        let [low, high] = wave.peaks(0, wave.frames);
        let maximum = low.abs().max(high.abs()).max(0.0001);
        let columns = ((plot.width() / 3.0) as usize)
            .clamp(1, 320)
            .min(wave.frames);
        let ink = role("VizInk");
        for column in 0..columns {
            let [low, high] = wave.peaks(
                column * wave.frames / columns,
                (column + 1) * wave.frames / columns,
            );
            let x = x_at((column as f32 + 0.5) / columns as f32);
            painter.vline(
                x,
                middle - high / maximum * amplitude..=middle - low / maximum * amplitude,
                Stroke::new(1.2, ink),
            );
        }
    }
    if display.band.is_some() {
        let ink = role(if dragging { "AccentBright" } else { "Accent" });
        painter.extend(Shape::dashed_line(
            &[egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
            Stroke::new(1.3, ink),
            3.0,
            3.0,
        ));
    }
    for &head in display
        .heads
        .iter()
        .filter(|&&head| (0.0..=1.0).contains(&head))
    {
        let x = x_at(head);
        painter.vline(x, plot.y_range(), Stroke::new(1.2, role("AccentBright")));
    }
    let ink = role("TextSecondary");
    for grain in display.grains.chunks_exact(3) {
        let [position, pan, level] = [grain[0], grain[1], grain[2]];
        if ![position, pan, level].iter().all(|value| value.is_finite()) {
            continue;
        }
        let point = Pos2::new(
            x_at(position.clamp(0.0, 1.0)),
            middle + (pan.clamp(0.0, 1.0) - 0.5) * 2.0 * amplitude,
        );
        let level = level.clamp(0.0, 1.0);
        painter.circle_filled(
            point,
            1.2 + level * 2.2,
            ink.gamma_multiply_u8([0x55, 0x99, 0xDD][((level * 3.0) as usize).min(2)]),
        );
    }
    painter.text(
        plot.left_top(),
        Align2::LEFT_TOP,
        format!("{:.0} gr/s", display.rate),
        FontId::monospace(10.0),
        role("TextAxis"),
    );
    if hover_drop {
        painter.rect_stroke(
            frame,
            3,
            Stroke::new(2.0, role("AccentBright")),
            StrokeKind::Inside,
        );
    }
}
