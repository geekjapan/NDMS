// SPDX-License-Identifier: AGPL-3.0-only
// Readouts follow Nota TransportViewModel.cs and DragNumber.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Ui, WidgetInfo, WidgetType};
use ndms_session::{Command, Stamp};
use ndms_transport::{MeterMap, MeterMarker};

use super::project_focus;
use crate::{
    Action, Desktop, Workspace, playback::Playback, record::tempo::Gesture, settings::Language,
    song::Song, theme::*,
};

pub(crate) struct Clock {
    pub beat: f64,
    pub bpm: f64,
    pub meter: MeterMarker,
    pub meter_locked: bool,
    pub(super) scene_meter: Option<MeterMarker>,
    seconds: f64,
    count_in: Option<String>,
}

impl Clock {
    pub fn read(workspace: &Workspace, playback: &Playback) -> Self {
        let song = &workspace.song;
        let beat = playback.beat;
        let stamp = workspace.session.stamp();
        let session = playback.listener_session_clock().filter(|snapshot| {
            snapshot.stamp.generation == stamp.generation
                && snapshot.stamp.revision == stamp.revision
        });
        let meter_locked = song.meter.has_markers();
        let scene_meter = session
            .filter(|_| !meter_locked)
            .and_then(|snapshot| snapshot.session_meter)
            .map(|meter| MeterMarker::new(0, meter.numerator.into(), meter.denominator.into()));
        let bpm = if song.automated_tempo {
            song.tempo.clock_bpm(beat)
        } else {
            session.map_or(song.base_bpm, |snapshot| snapshot.session_bpm)
        };
        let seconds = if song.automated_tempo || session.is_none() {
            song.tempo.seconds_at(beat)
        } else {
            beat * 60.0 / bpm
        };
        Self {
            beat,
            bpm,
            meter: scene_meter.unwrap_or_else(|| song.meter.at_beat(beat).marker),
            meter_locked,
            scene_meter,
            seconds,
            count_in: playback.count_in_readout(),
        }
    }
}

pub(super) fn position(
    ui: &mut Ui,
    song: &Song,
    clock: &Clock,
    show_time: &mut bool,
    language: Language,
) {
    let (text, unit) = if let Some(count_in) = &clock.count_in {
        (count_in.clone(), "count-in")
    } else if *show_time {
        (super::time_ruler::time_text(clock.seconds, 3), "time")
    } else {
        let (bar, bar_start, denominator) = if let Some(meter) = clock.scene_meter {
            // A scene signature reaches the screens as its numerator, like the base one.
            let length = f64::from(meter.numerator);
            let bar = (clock.beat / length).floor() as u32;
            (bar, f64::from(bar) * length, 4)
        } else {
            let bar = song.bars.bar_at_beat(clock.beat);
            let marker = song.bars.at_bar(bar).marker;
            (bar, song.bars.beat_at_bar(bar), marker.denominator)
        };
        let pulses = (clock.beat - bar_start).max(0.0) * f64::from(denominator) / 4.0;
        let pulse = (pulses.floor() as u32).saturating_add(1);
        let ticks = (pulses.fract() * 100.0) as u32;
        (
            format!("{}.{pulse}.{ticks:02}", bar.saturating_add(1)),
            "bars",
        )
    };
    let name = language.text("Switch between bars and time");
    let value = format!("{text} {}", language.text(unit));
    let label = digits(&value, 15.0).color(color(AMBER));
    let response = ui
        .add_sized([117.0, 30.0], egui::Button::new(label).fill(color(CONTROL)))
        .on_hover_text(name);
    let response = project_focus(ui, response);
    response.widget_info(|| {
        let mut info = WidgetInfo::selected(WidgetType::Button, true, *show_time, name);
        info.current_text_value = Some(value.clone());
        info
    });
    if response.clicked() {
        *show_time = !*show_time;
        ui.ctx().request_repaint();
    }
}

/// Input emitted by the enabled Tempo field. The original stamp stays on other tempo inputs.
pub(crate) struct TempoFieldInput {
    stamp: Stamp,
    epoch: u64,
    frame: u64,
    capturing: bool,
    gesture: Gesture,
}

impl TempoFieldInput {
    pub(crate) fn resolve(self, app: &Desktop, ctx: &egui::Context) -> Option<(Stamp, Gesture)> {
        let current = app.workspace.as_ref()?.session.stamp();
        (self.epoch == app.tempo_recording.field_epoch()
            && self.capturing == app.recording.capturing()
            && ctx.cumulative_frame_nr().saturating_sub(self.frame) <= 1
            && (self.stamp == current
                || (self.capturing
                    && app.take_carries_tempo()
                    && app
                        .tempo_recording
                        .field_revision_matches(self.stamp, current))))
        .then_some((current, self.gesture))
    }

    #[cfg(test)]
    pub(crate) fn emitted(&self) -> (Stamp, Gesture) {
        (self.stamp, self.gesture)
    }
}

#[derive(Clone, Copy)]
struct FieldEdit {
    widget: Stamp,
    revision: Stamp,
    epoch: u64,
    frame: u64,
    capturing: bool,
}

pub(super) fn tempo(
    ui: &mut Ui,
    app: &Desktop,
    bpm: f64,
    stamp: Stamp,
    language: Language,
    blocked: bool,
) -> egui::InnerResponse<Option<Action>> {
    let recording = &app.tempo_recording;
    let scope = ui.id().with("tempo field edit");
    let frame = ui.ctx().cumulative_frame_nr();
    let epoch = recording.field_epoch();
    let capturing = app.recording.capturing();
    let interactive = ui.is_visible() && ui.is_enabled() && !ui.is_sizing_pass();
    let previous = interactive
        .then(|| {
            ui.data_mut(|data| {
                let edit = data.get_temp::<FieldEdit>(scope);
                data.remove::<FieldEdit>(scope);
                edit
            })
        })
        .flatten()
        .filter(|edit| {
            edit.epoch == epoch
                && edit.capturing == capturing
                && frame.saturating_sub(edit.frame) <= 1
                && recording.field_revision_matches(edit.revision, stamp)
        });
    // A completion frame can finish the active interaction without admitting a new press.
    let can_continue = previous.is_some()
        && !ui.input(|input| input.pointer.primary_pressed())
        && app.arrangement_tap_waits_for_completed_start()
        && !app.settings.is_open()
        && app.modal.is_none()
        && app.pending_project_save.is_none();
    let enabled = !blocked || can_continue;
    let widget = previous
        .filter(|_| enabled)
        .map_or(stamp, |edit| edit.widget);
    let tap_interleaved = app.count_in_has_queued_tap()
        || app.arrangement_tap_waits_for_completed_start()
        || (widget != stamp && recording.field_revision_matches(widget, stamp));
    let field = ui.add_enabled_ui(enabled, |ui| {
        Field::Tempo.show(
            ui,
            bpm,
            widget,
            Some((epoch, capturing)),
            language,
            tap_interleaved,
        )
    });
    let (gesture, active) = field.inner;
    if interactive && active {
        ui.data_mut(|data| {
            data.insert_temp(
                scope,
                FieldEdit {
                    widget,
                    revision: stamp,
                    epoch,
                    frame,
                    capturing,
                },
            );
        });
    }
    let action = gesture.filter(|_| interactive).map(|gesture| {
        Action::TempoField(TempoFieldInput {
            stamp,
            epoch,
            frame,
            capturing,
            gesture,
        })
    });
    egui::InnerResponse {
        inner: action,
        response: field.response,
    }
}

pub(super) fn meter(
    ui: &mut Ui,
    meter: MeterMarker,
    stamp: Stamp,
    locked: bool,
    language: Language,
) -> Option<Command> {
    let language_text = language.text("The time signature track controls this meter.");
    let response = ui.add_enabled_ui(!locked, |ui| {
        let numerator = Field::Numerator
            .show(ui, f64::from(meter.numerator), stamp, None, language, false)
            .0;
        ui.label(secondary("/"));
        let denominator = Field::Denominator
            .show(
                ui,
                f64::from(meter.denominator),
                stamp,
                None,
                language,
                false,
            )
            .0;
        let under_pointer = MeterMarker::new(
            0,
            dragged(&numerator).unwrap_or(meter.numerator),
            dragged(&denominator).unwrap_or(meter.denominator),
        );
        if dragged(&numerator).or(dragged(&denominator)).is_some() {
            let drag = DraggedMeter {
                stamp,
                marker: under_pointer,
                fresh: true,
            };
            ui.data_mut(|data| data.insert_temp(DraggedMeter::id(), drag));
        }
        (committed(numerator), committed(denominator))
    });
    if locked {
        response.response.on_disabled_hover_text(language_text);
    }
    let (numerator, denominator) = response.inner;
    if numerator.is_none() && denominator.is_none() {
        return None;
    }
    Some(Command::SetTimeSignature {
        numerator: u8::try_from(numerator.map_or(meter.numerator, |value| value as u32)).ok()?,
        denominator: u8::try_from(denominator.map_or(meter.denominator, |value| value as u32))
            .ok()?,
    })
}

/// The signature under the pointer, until the drag ends.
#[derive(Clone, Copy)]
struct DraggedMeter {
    stamp: Stamp,
    marker: MeterMarker,
    /// Written in this frame. A drag that wrote nothing since has ended.
    fresh: bool,
}

impl DraggedMeter {
    fn id() -> egui::Id {
        egui::Id::new("dragged-time-signature")
    }
}

/// Bar lines and bar numbers follow a signature while it is dragged (MainWindow.axaml.cs 330-337).
/// The project changes once, when the drag ends.
pub(super) fn follow_dragged_meter(ctx: &egui::Context, workspace: &mut Workspace) {
    let id = DraggedMeter::id();
    let Some(drag) = ctx.data_mut(|data| {
        let drag = data.get_temp::<DraggedMeter>(id);
        data.remove::<DraggedMeter>(id);
        drag
    }) else {
        return;
    };
    // An edit has read the song again.
    if drag.stamp != workspace.session.stamp() {
        return;
    }
    let meter = if drag.fresh {
        MeterMap::from_manifest(&serde_json::json!({"transport": {
            "timeSigNumerator": drag.marker.numerator,
            "timeSigDenominator": drag.marker.denominator,
        }}))
    } else {
        MeterMap::from_manifest(workspace.session.document().manifest())
    };
    if let Ok(meter) = meter {
        workspace.song.bars = meter.screen_bars();
        workspace.song.meter = meter;
    }
    if drag.fresh {
        let shown = DraggedMeter {
            fresh: false,
            ..drag
        };
        ctx.data_mut(|data| data.insert_temp(id, shown));
    }
    ctx.request_repaint();
}

fn dragged(gesture: &Option<Gesture>) -> Option<u32> {
    match gesture {
        Some(Gesture::Drag { bpm, .. }) => Some(*bpm as u32),
        _ => None,
    }
}

fn committed(gesture: Option<Gesture>) -> Option<f64> {
    match gesture? {
        Gesture::Set(bpm) | Gesture::Release { bpm, changed: true } => Some(bpm),
        _ => None,
    }
}

#[derive(Clone, Copy, Hash)]
enum Field {
    Tempo,
    Numerator,
    Denominator,
}

#[derive(Clone, Copy, Default)]
struct Drag {
    start: f64,
    y: f32,
    preview: f64,
}

impl Field {
    fn show(
        self,
        ui: &mut Ui,
        original: f64,
        stamp: Stamp,
        epoch: Option<(u64, bool)>,
        language: Language,
        tap_interleaved: bool,
    ) -> (Option<Gesture>, bool) {
        let (name, range, decimals, width) = match self {
            Self::Tempo => ("Tempo in BPM", 20.0..=300.0, 2, 56.0),
            Self::Numerator => ("Time signature numerator", 1.0..=16.0, 0, 26.0),
            Self::Denominator => ("Time signature denominator", 1.0..=16.0, 0, 26.0),
        };
        ui.push_id((self, stamp.generation, stamp.revision, epoch), |ui| {
            let key = ui.id();
            let previous = ui.data_mut(|data| data.remove_temp::<Drag>(key));
            let mut value = previous.map_or(original, |drag| drag.preview);
            let authored_input = key.with("authored tempo input");
            let prior = if matches!(self, Self::Tempo) {
                ui.data_mut(|data| data.remove_temp::<Option<(egui::Id, bool)>>(authored_input))
                    .flatten()
            } else {
                None
            };
            let previous_text =
                prior.and_then(|(id, _)| ui.data(|data| data.get_temp::<String>(id)));
            let typed_this_input = tap_interleaved
                && ui.input(|input| {
                    input
                        .events
                        .iter()
                        .take_while(|event| {
                            !matches!(
                                event,
                                egui::Event::Key {
                                    key: egui::Key::Enter,
                                    pressed: true,
                                    ..
                                }
                            )
                        })
                        .any(|event| match event {
                            egui::Event::Text(text)
                            | egui::Event::Paste(text)
                            | egui::Event::Ime(egui::ImeEvent::Commit(text)) => !text.is_empty(),
                            _ => false,
                        })
                });
            let mut input = egui::DragValue::new(&mut value)
                .range(range)
                .clamp_existing_to_range(false)
                .speed(0.5)
                .fixed_decimals(decimals)
                .update_while_editing(false);
            let parsed = std::cell::Cell::new(false);
            let text_changed_at_commit = std::cell::Cell::new(false);
            if matches!(self, Self::Tempo) {
                input = input.custom_parser(|text| {
                    let value = parse_tempo_input(text);
                    parsed.set(value.is_some());
                    // A deletion or cut records intent only if it changed the buffer.
                    text_changed_at_commit.set(
                        previous_text
                            .as_deref()
                            .is_some_and(|before| before != text),
                    );
                    value
                });
            }
            let response = ui
                .add_sized([width, 26.0], input)
                .on_hover_text(language.text("Drag vertically or type a value"));
            let response = project_focus(ui, response);
            #[cfg(test)]
            if matches!(self, Self::Tempo) {
                let probe_id = egui::Id::new("tempo521-widget");
                let probe = (
                    response.id,
                    response.rect,
                    stamp,
                    response.enabled(),
                    response.dragged(),
                    response.drag_stopped(),
                    response.has_focus(),
                );
                ui.ctx().data_mut(|data| data.insert_temp(probe_id, probe));
            }
            let focused = ui.input(|i| i.focused && !i.key_pressed(egui::Key::Escape));
            if matches!(self, Self::Tempo) && !focused {
                response.surrender_focus();
            }
            let editing = response.enabled() && focused;
            let mut gesture = None;
            let mut unedited_tap_text = false;
            let repeat_tempo = if matches!(self, Self::Tempo) {
                let typed = prior.is_some_and(|(_, authored)| {
                    authored || typed_this_input || text_changed_at_commit.get()
                });
                if editing && response.has_focus() {
                    let authored = typed || (response.changed() && value == original);
                    ui.data_mut(|data| {
                        data.insert_temp(authored_input, Some((response.id, authored)));
                    });
                }
                // DragValue parses on focus loss. A queued TAP can change the numeric value
                // during that commit even when the editor's displayed text was never edited.
                let committed_during_tap = tap_interleaved && parsed.get() && response.lost_focus();
                unedited_tap_text = committed_during_tap && !typed;
                committed_during_tap && typed
            } else {
                false
            };
            if editing {
                if let Some(pointer) = response.interact_pointer_pos() {
                    let drag = previous.or_else(|| {
                        ui.input(|i| {
                            (response.is_pointer_button_down_on() && i.pointer.primary_pressed())
                                .then(|| Drag {
                                    start: original,
                                    y: i.pointer.press_origin().unwrap_or(pointer).y,
                                    preview: original,
                                })
                        })
                    });
                    if let Some(mut drag) = drag {
                        let delta = f64::from(drag.y - pointer.y) * 0.5;
                        drag.preview = if delta.abs() < 0.5 {
                            drag.start
                        } else {
                            self.normalize(drag.start + delta, true)
                        };
                        if response.is_pointer_button_down_on() {
                            ui.data_mut(|data| data.insert_temp(key, drag));
                            if response.dragged() {
                                ui.ctx().request_repaint();
                                gesture = Some(Gesture::Drag {
                                    bpm: drag.preview,
                                    changed: drag.preview != drag.start,
                                });
                            }
                        } else if response.drag_stopped_by(egui::PointerButton::Primary)
                            && ui.input(|i| i.pointer.primary_released())
                        {
                            gesture = Some(Gesture::Release {
                                bpm: drag.preview,
                                changed: drag.preview != drag.start,
                            });
                        }
                    }
                }
                if !response.dragged()
                    && !response.drag_stopped()
                    && !unedited_tap_text
                    && (response.changed() || repeat_tempo)
                    && value.is_finite()
                {
                    value = self.normalize(value, false);
                    gesture = (value != original || repeat_tempo).then_some(Gesture::Set(value));
                } else {
                    value = ui
                        .data(|data| data.get_temp::<Drag>(key))
                        .map_or(original, |d| d.preview);
                }
            } else {
                value = original;
            }
            response.widget_info(|| {
                let mut info = WidgetInfo::drag_value(response.enabled(), value);
                info.label = Some(language.text(name).into());
                info
            });
            let dragging = ui.data(|data| data.get_temp::<Drag>(key)).is_some();
            let active = editing && (dragging || response.has_focus());
            #[cfg(test)]
            if matches!(self, Self::Tempo) {
                let probe_id = egui::Id::new("arrangement-numeric-regression-field");
                let probe = (
                    response.id,
                    response.rect,
                    response.enabled(),
                    response.has_focus(),
                    stamp,
                    gesture,
                );
                ui.ctx().data_mut(|data| data.insert_temp(probe_id, probe));
            }
            (gesture, active)
        })
        .inner
    }

    fn normalize(self, value: f64, dragging: bool) -> f64 {
        match self {
            Self::Tempo if dragging => value.round_ties_even().clamp(20.0, 300.0),
            Self::Tempo => ((value * 100.0).round_ties_even() / 100.0).clamp(20.0, 300.0),
            Self::Numerator => value.round_ties_even().clamp(1.0, 16.0),
            Self::Denominator => [1.0_f64, 2.0, 4.0, 8.0, 16.0]
                .into_iter()
                .min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()))
                .unwrap_or(4.0),
        }
    }
}

// Match DragValue's whitespace and minus handling. Reject non-finite text before its clamp.
fn parse_tempo_input(text: &str) -> Option<f64> {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if c == '−' { '-' } else { c })
        .collect::<String>()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A launched scene sets the numerator every screen counts with (MainWindow.axaml.cs
    /// 330-343 and 1022, TransportViewModel.cs 407-410).
    #[test]
    fn a_scene_signature_counts_bars_by_its_numerator() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let document = ndms_project::ProjectDocument::new();
        let workspace = Workspace::new(document, &ctx, false);
        for (numerator, denominator) in [(3, 4), (6, 8), (7, 8)] {
            let meter = MeterMarker::new(0, numerator, denominator);
            let clock = Clock {
                beat: f64::from(numerator) + 1.5,
                bpm: 120.0,
                meter,
                meter_locked: false,
                scene_meter: Some(meter),
                seconds: 0.0,
                count_in: None,
            };
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    position(ui, &workspace.song, &clock, &mut false, Language::English);
                });
            });
            let tree = output.platform_output.accesskit_update.unwrap();
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, node)| node.value() == Some("2.2.50 bars")),
                "{numerator}/{denominator}"
            );
        }
    }
}
