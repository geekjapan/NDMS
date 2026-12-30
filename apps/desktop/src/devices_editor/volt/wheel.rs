// SPDX-License-Identifier: AGPL-3.0-only
// Volt wheel behavior follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use eframe::egui::{self, Context, Id, Ui, ViewportId};
use ndms_engine::LiveMidiEvent;
use ndms_instruments::PitchWheel;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError};
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, Stamp, TrackId};

use crate::devices_editor::{
    Card, Chain,
    parameters::{instrument_control, record_touch},
};

const REQUEST: &str = "ndms.volt.pitch-wheel";
/// The wheel rests halfway along its 0..1 travel, as in Nota's PerformWheel.
const CENTER: f64 = 0.5;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    generation: u64,
    track: TrackId,
    device: DeviceId,
}

impl Target {
    fn index(self, session: &ProjectSession) -> Option<usize> {
        if session.stamp().generation != self.generation
            || session.device_id(self.track, DeviceKind::Instrument, 0) != Some(self.device)
        {
            return None;
        }
        session.track_index(self.track)
    }
}

#[derive(Clone)]
enum Destination {
    Track(Target),
    Rack(PitchWheel),
}

#[derive(Clone, Copy)]
pub(in crate::devices_editor) enum Route<'a> {
    Track(TrackId, DeviceId),
    Rack(&'a PitchWheel),
}

impl Route<'_> {
    fn destination(self, generation: u64) -> Destination {
        match self {
            Self::Track(track, device) => Destination::Track(Target {
                generation,
                track,
                device,
            }),
            Self::Rack(wheel) => Destination::Rack(wheel.clone()),
        }
    }
}

#[derive(Clone)]
struct Request {
    stamp: Stamp,
    destination: Destination,
    frame: u64,
    value: f64,
}

#[derive(Clone, Copy)]
pub(in crate::devices_editor) enum Pitch {
    Volt {
        inline: bool,
    },
    /// Rests where the patch stores its bend.
    Stored(f64),
    /// Rests there too, on an instrument that adds MIDI bend to the stored one.
    Added(f64),
}

/// The wheel of a card on `bend`, the control at `index`. A held wheel writes that control into
/// an armed lane, and letting go puts the control back to its middle (PerformWheel.cs:72-87).
pub(in crate::devices_editor) fn bend(
    ui: &mut Ui,
    (card, chain): (Card<'_>, Chain<'_>),
    route: Option<Route<'_>>,
    range: f64,
    (index, shown, stored): (usize, f64, f64),
    commands: &mut Vec<Command>,
) {
    let (response, held) = turn(ui, chain.session, route, range, Pitch::Stored(shown));
    instrument_control(ui, &response, card, chain, index);
    record_touch(ui, card, chain, index, held);
    if matches!(held, Some((_, true))) && stored != 0.5 {
        commands.push(Command::SetDeviceParameter {
            device: card.id,
            index,
            value: 0.5,
        });
    }
}

pub(in crate::devices_editor) fn show(
    ui: &mut Ui,
    session: &ProjectSession,
    route: Option<Route<'_>>,
    range: f64,
    pitch: Pitch,
) -> egui::Response {
    turn(ui, session, route, range, pitch).0
}

/// The wheel with the bend it is held at, and the bend it springs back to when it is let go.
fn turn(
    ui: &mut Ui,
    session: &ProjectSession,
    route: Option<Route<'_>>,
    range: f64,
    pitch: Pitch,
) -> (egui::Response, Option<(f64, bool)>) {
    let (inline, resting) = match pitch {
        Pitch::Volt { inline } => (inline, CENTER),
        Pitch::Stored(bend) | Pitch::Added(bend) => (true, bend),
    };
    let key = ui.id().with("volt-pitch-wheel");
    let stamp = session.stamp();
    let active = ui
        .data(|data| data.get_temp::<(Stamp, f64)>(key))
        .filter(|(started, _)| *started == stamp);
    let mut value = active.map_or(resting, |(_, value)| value);
    ui.spacing_mut().slider_width = if inline { 54.0 } else { 98.0 };
    let response = ui
        .add_enabled(
            route.is_some(),
            egui::Slider::new(&mut value, 0.0..=1.0)
                .vertical()
                .show_value(false),
        )
        .on_hover_text("Pitch bend · Returns to center")
        .on_disabled_hover_text("Pitch follows rack MIDI");
    // This spring-loaded wheel follows a held pointer or key, not a stored slider value.
    ui.ctx().accesskit_node_builder(response.id, |node| {
        use egui::accesskit::Action;
        for action in [Action::SetValue, Action::Increment, Action::Decrement] {
            node.remove_action(action);
        }
    });
    let focused = ui.input(|input| input.focused && !input.key_pressed(egui::Key::Escape));
    let has_focus = response.has_focus();
    let pointer_down = response.is_pointer_button_down_on();
    let (started, held) = ui.input(|input| {
        let pointer = pointer_down && input.pointer.primary_down();
        let keyboard = has_focus
            && [egui::Key::ArrowUp, egui::Key::ArrowDown]
                .into_iter()
                .any(|key| input.key_down(key));
        let key_pressed = has_focus
            && input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::ArrowUp | egui::Key::ArrowDown,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            });
        (
            pointer && input.pointer.primary_pressed() || key_pressed,
            pointer || keyboard,
        )
    });
    let touch = if let Some(route) = route
        && response.enabled()
        && focused
        && held
        && (started || active.is_some())
    {
        let request = Request {
            stamp,
            destination: route.destination(stamp.generation),
            frame: ui.ctx().cumulative_frame_nr_for(ViewportId::ROOT),
            value: match (pitch, route) {
                (Pitch::Added(_), Route::Track(..)) => (value + CENTER - resting).clamp(0.0, 1.0),
                _ => value,
            },
        };
        ui.data_mut(|data| {
            data.insert_temp(key, (stamp, value));
            data.insert_temp(Id::new(REQUEST), request);
        });
        Some((value, false))
    } else {
        ui.data_mut(|data| data.remove::<(Stamp, f64)>(key));
        value = resting;
        active.map(|_| (CENTER, true))
    };
    let semitones = (value - CENTER) * 2.0 * range;
    let readout = if !matches!(pitch, Pitch::Volt { .. }) && semitones.abs() < 0.05 {
        format!("±{range:.0} st")
    } else {
        format!("{semitones:+.1} st")
    };
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::slider(true, value, "Pitch bend");
        info.current_text_value = Some(readout.clone());
        info
    });
    ui.label(crate::theme::secondary(loc("Pitch")));
    ui.label(readout);
    (response, touch)
}

#[derive(Default)]
pub(crate) struct VoltBendPreview {
    held: Option<(Target, f64, GraphStamp)>,
    rack: Option<HeldWheel>,
}

struct HeldWheel(PitchWheel);

impl Drop for HeldWheel {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl VoltBendPreview {
    pub(crate) fn update(
        &mut self,
        ctx: &Context,
        mut control: Option<&mut Control>,
        session: Option<&ProjectSession>,
        available: bool,
    ) {
        let request = ctx.data_mut(|data| {
            let key = Id::new(REQUEST);
            let request = data.get_temp::<Request>(key);
            data.remove::<Request>(key);
            request
        });
        let (Some(control), Some(session)) = (control.as_mut(), session) else {
            self.held = None;
            self.rack = None;
            return;
        };
        let stamp = session.stamp();
        let graph = GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        let next = request
            .filter(|request| {
                available
                    && request.stamp == stamp
                    && request.frame == ctx.cumulative_frame_nr_for(ViewportId::ROOT)
            })
            .map(|request| (request.destination, request.value));
        let (track_request, rack_request) = match next {
            Some((Destination::Track(target), value)) if target.index(session).is_some() => {
                (Some((target, value)), None)
            }
            Some((Destination::Rack(wheel), value)) if control.requested_stamp() == graph => {
                (None, Some((wheel, value)))
            }
            _ => (None, None),
        };
        if let Some((wheel, value)) = rack_request {
            wheel.set(value as f32);
            if self.rack.as_ref().is_none_or(|held| held.0 != wheel) {
                self.rack = Some(HeldWheel(wheel));
            }
        } else {
            self.rack = None;
        }
        if let Some((target, _, _)) = self.held
            && track_request.is_none_or(|(next, _)| next != target)
        {
            if let Some(track) = target.index(session)
                && !send(control, graph, track, CENTER, ctx)
            {
                return;
            }
            self.held = None;
        }
        if let Some((target, value)) = track_request
            && self.held != Some((target, value, graph))
            && let Some(track) = target.index(session)
            && send(control, graph, track, value, ctx)
        {
            self.held = Some((target, value, graph));
        }
    }
}

fn send(control: &mut Control, graph: GraphStamp, track: usize, value: f64, ctx: &Context) -> bool {
    if control.requested_stamp() != graph {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
        return false;
    }
    match control.enqueue_live_midi(
        graph,
        &[LiveMidiEvent::new(MidiEvent {
            frame_offset: 0,
            track,
            role: 0,
            channel: 0,
            kind: MidiEventKind::controller(128, value as f32 * 2.0 - 1.0),
        })],
    ) {
        Ok(()) | Err(LiveMidiSubmitError::Closed) => true,
        Err(LiveMidiSubmitError::Full | LiveMidiSubmitError::Stale) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use ndms_project::ProjectDocument;

    #[test]
    fn pointer_bend_reaches_the_renderer_and_centers_without_updating_the_patch() {
        let doc = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":6}}]
            }))
            .unwrap();
        let session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let stamp = session.stamp();
        let graph = GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        let renderer = ndms_engine::Renderer::prepare(session.document(), 44_100).unwrap();
        let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
        control.play();
        let ctx = Context::default();
        let mut preview = VoltBendPreview::default();

        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let mut draw = |route, focused, events| {
            let mut bounds = Rect::NOTHING;
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(280.0, 320.0))),
                    focused,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        bounds = show(ui, &session, route, 2.0, Pitch::Volt { inline: false }).rect;
                    });
                    preview.update(ctx, Some(&mut control), Some(&session), true);
                },
            );
            audio.process(&mut [[0.0; 2]; 128]);
            (bounds, control.delivered_controller(0, 128))
        };

        let (bounds, idle) = draw(None, true, vec![]);
        assert!(idle.is_none());
        let top = egui::pos2(bounds.center().x, bounds.top() + 8.0);
        assert_eq!(
            draw(
                None,
                true,
                vec![Event::PointerMoved(top), button(top, true)]
            )
            .1,
            None
        );
        let mut frame = |focused, events| draw(Some(Route::Track(track, device)), focused, events);
        assert_eq!(frame(true, vec![Event::PointerMoved(top)]).1, None);
        assert_eq!(frame(true, vec![button(top, false)]).1, None);
        let (_, bent) = frame(true, vec![Event::PointerMoved(top), button(top, true)]);
        assert!(bent.is_some_and(|value| value > 0.5), "{bent:?}");
        assert_eq!(frame(false, vec![Event::WindowFocused(false)]).1, Some(0.0));
        assert_eq!(frame(true, vec![Event::PointerMoved(top)]).1, Some(0.0));
        assert_eq!(frame(true, vec![button(top, false)]).1, Some(0.0));
        assert!(
            frame(true, vec![Event::PointerMoved(top), button(top, true)])
                .1
                .is_some_and(|value| value > 0.5)
        );
        assert_eq!(frame(true, vec![button(top, false)]).1, Some(0.0));
        // PerformWheel.cs:107 clamps the wheel to 0..1, so both ends reach the whole range.
        frame(true, vec![Event::PointerMoved(top), button(top, true)]);
        for (y, value) in [(-50.0, 1.0), (400.0, -1.0)] {
            let past = egui::pos2(top.x, y);
            assert_eq!(frame(true, vec![Event::PointerMoved(past)]).1, Some(value));
        }
        assert_eq!(frame(true, vec![button(top, false)]).1, Some(0.0));
        assert_eq!(session.stamp(), stamp);
    }
}
