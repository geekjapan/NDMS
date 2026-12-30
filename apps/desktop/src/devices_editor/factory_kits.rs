// SPDX-License-Identifier: AGPL-3.0-only
// Factory kit selection follows Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};

use eframe::egui::{self, Context, Ui};
use ndms_instruments::factory_kits::{Kit, factory_kits};
use ndms_racks::RackKind;
use ndms_session::{
    DeviceId, DeviceKind, FactoryKitDestination, FactoryKitPreview, ProjectSession, Stamp, TrackId,
};

const REQUEST: &str = "factory-kit-load";

#[derive(Clone, Copy)]
pub(crate) enum Target {
    TopLevel(FactoryKitDestination),
    Nested {
        track: TrackId,
        rack: DeviceId,
        chain: usize,
    },
    /// A chain of an Instrument Rack, or a new one after the others.
    Chain {
        track: TrackId,
        rack: DeviceId,
        chain: Option<usize>,
    },
    /// A drop that changes nothing and says why.
    Refused(&'static str),
}

#[derive(Clone, Copy)]
pub(crate) struct BrowserKit {
    stamp: Stamp,
    kit: &'static Kit,
    rhythm: bool,
}

impl BrowserKit {
    pub(crate) fn new(stamp: Stamp, kit: &'static Kit, rhythm: bool) -> Self {
        Self { stamp, kit, rhythm }
    }

    pub(crate) fn enqueue(self, ctx: &Context, session: &ProjectSession, track: Option<TrackId>) {
        if self.stamp != session.stamp() {
            return;
        }
        let existing = track.filter(|track| {
            let Some(index) = session.track_index(*track) else {
                return false;
            };
            let node = &session.document().manifest()["tracks"][index];
            let instrument = &node["instrument"];
            node["type"] == 1
                && matches!(instrument["kind"].as_i64(), Some(4 | 12))
                && instrument["pluginId"].as_str().is_none_or(str::is_empty)
        });
        let destination = match existing {
            Some(track) => FactoryKitDestination::Existing(track),
            None if self.rhythm => FactoryKitDestination::NewRhythm,
            None => FactoryKitDestination::NewDrumRack,
        };
        request(
            ctx,
            self.stamp,
            Target::TopLevel(destination),
            self.kit,
            true,
        );
    }
}

/// The Instrument Rack that is the track's own instrument.
fn instrument_rack(session: &ProjectSession, track: TrackId) -> Option<DeviceId> {
    let index = session.track_index(track)?;
    let instrument = &session.document().manifest()["tracks"][index]["instrument"];
    (instrument["kind"] == 3 && instrument["pluginId"].as_str().is_none_or(str::is_empty))
        .then(|| session.device_id(track, DeviceKind::Instrument, 0))
        .flatten()
}

pub(crate) struct KitDrop {
    kit: BrowserKit,
    track: Option<TrackId>,
    column: bool,
}

impl KitDrop {
    pub(crate) fn take(
        ui: &Ui,
        rect: egui::Rect,
        stamp: Stamp,
        track: Option<TrackId>,
    ) -> Option<Self> {
        if !ui.is_enabled() || !rect.is_positive() || !ui.rect_contains_pointer(rect) {
            return None;
        }
        let kit = egui::DragAndDrop::payload::<BrowserKit>(ui.ctx())?;
        if kit.stamp != stamp {
            return None;
        }
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            2.0,
            egui::Stroke::new(1.0, crate::theme::color(crate::theme::AMBER)),
            egui::StrokeKind::Inside,
        );
        if ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary)) {
            egui::DragAndDrop::clear_payload(ui.ctx());
            Some(Self {
                kit: *kit,
                track,
                column: false,
            })
        } else {
            None
        }
    }

    /// Dropped on a Session column, where an Instrument Rack takes the kit as a new chain
    /// (DeviceInsertService.cs:280-286).
    pub(crate) fn on_column(mut self) -> Self {
        self.column = true;
        self
    }

    pub(crate) fn enqueue(self, ctx: &Context, session: &ProjectSession) {
        let rack = self
            .track
            .filter(|_| self.column)
            .and_then(|track| Some((track, instrument_rack(session, track)?)));
        match rack {
            Some((track, rack)) => self.load_chain(ctx, RackKind::Instrument, track, rack, None),
            None => self.kit.enqueue(ctx, session, self.track),
        }
    }

    /// Dropped on a rack's own chains. Only an Instrument Rack takes a kit
    /// (RackCard.Chains.cs:255-262, 331-350).
    pub(super) fn load_chain(
        self,
        ctx: &Context,
        kind: RackKind,
        track: TrackId,
        rack: DeviceId,
        chain: Option<usize>,
    ) {
        let target = match kind {
            _ if self.kit.rhythm => Target::Refused("This kit can't go in a rack chain."),
            RackKind::Instrument => Target::Chain { track, rack, chain },
            RackKind::Audio => Target::Refused("An Audio Effect Rack takes audio effects."),
            RackKind::Midi => Target::Refused("A MIDI Effect Rack takes MIDI effects."),
            RackKind::Drum => Target::Refused("Drop a kit on the Drum Rack, not on a pad."),
        };
        request(ctx, self.kit.stamp, target, self.kit.kit, false);
    }

    /// Keep a kit released on a pad or voice from reaching the card behind it, as in Nota
    /// (RackCardView.Drum.cs:301-312, 816; RhythmInstrumentCard.cs:233-244).
    pub(super) fn swallow(ui: &Ui, rect: egui::Rect) {
        if egui::DragAndDrop::has_payload_of_type::<BrowserKit>(ui.ctx())
            && ui.rect_contains_pointer(rect)
            && ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
        {
            egui::DragAndDrop::clear_payload(ui.ctx());
        }
    }
}

#[derive(Clone)]
struct Request {
    stamp: Stamp,
    target: Target,
    kit: &'static Kit,
    browser: bool,
}

fn request(ctx: &Context, stamp: Stamp, target: Target, kit: &'static Kit, browser: bool) {
    ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::new(REQUEST),
            Some(Request {
                stamp,
                target,
                kit,
                browser,
            }),
        )
    });
    ctx.request_repaint();
}

pub(super) fn picker(ui: &mut Ui, stamp: Stamp, target: Target, current: Option<&str>) -> bool {
    let catalog = factory_kits();
    let current_name = current.and_then(|id| catalog.iter().find(|kit| kit.id == id));
    let caption = current_name.map_or_else(
        || "Factory kit".to_owned(),
        |kit| format!("Kit: {}", kit.name),
    );
    let width = (ui.available_width() - 2.0 * ui.spacing().button_padding.x).clamp(1.0, 160.0);
    ui.push_id((stamp.generation, stamp.revision), |ui| {
        let mut picked = false;
        egui::ComboBox::from_id_salt("factory-kit")
            .selected_text(caption)
            .width(width)
            .height(270.0)
            .truncate()
            .show_ui(ui, |ui| {
                for kit in catalog {
                    if ui
                        .selectable_label(current == Some(kit.id.as_str()), &kit.name)
                        .on_hover_text(&kit.blurb)
                        .clicked()
                    {
                        request(ui.ctx(), stamp, target, kit, false);
                        picked = true;
                        ui.close();
                    }
                }
            });
        picked
    })
    .inner
}

#[derive(Default)]
pub(crate) struct Jobs {
    pending: Option<Job>,
    revealed_track: Option<TrackId>,
}

struct Job {
    request: Request,
    cancelled: Arc<AtomicBool>,
    result: Receiver<Result<FactoryKitPreview, ndms_session::SessionError>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Jobs {
    pub(crate) fn take_revealed_track(&mut self) -> Option<TrackId> {
        self.revealed_track.take()
    }

    pub(crate) fn pump(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
    ) -> Result<bool, String> {
        if self
            .pending
            .as_ref()
            .is_some_and(|job| job.request.stamp != session.stamp())
        {
            self.pending = None;
        }
        if let Some(request) = ctx.data_mut(|data| {
            data.remove_temp::<Option<Request>>(egui::Id::new(REQUEST))
                .flatten()
        }) && request.stamp == session.stamp()
        {
            let work = match request.target {
                Target::TopLevel(destination) => session
                    .prepare_factory_kit(request.stamp, destination)
                    .map(|work| {
                        if request.browser {
                            work.with_starter_clip()
                        } else {
                            work
                        }
                    }),
                Target::Nested { track, rack, chain } => {
                    session.prepare_nested_factory_kit(request.stamp, track, rack, chain)
                }
                Target::Chain { track, rack, chain } => {
                    session.prepare_rack_chain_factory_kit(request.stamp, track, rack, chain)
                }
                Target::Refused(reason) => return Err(reason.into()),
            }
            .map_err(|error| error.to_string())?;
            let (sender, result) = mpsc::sync_channel(1);
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancelled = Arc::clone(&cancelled);
            let repaint = ctx.clone();
            let id = request.kit.id.as_str();
            self.pending = None;
            std::thread::Builder::new()
                .name("ndms-factory-kit".into())
                .spawn(move || {
                    let result = work.prepare(id, || worker_cancelled.load(Ordering::Relaxed));
                    let _ = sender.send(result);
                    repaint.request_repaint();
                })
                .map_err(|error| error.to_string())?;
            self.pending = Some(Job {
                request,
                cancelled,
                result,
            });
            return Ok(false);
        }
        let Some(job) = &self.pending else {
            return Ok(false);
        };
        let preview = match job.result.try_recv() {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(TryRecvError::Empty) => return Ok(false),
            Err(TryRecvError::Disconnected) => Err("Factory kit preparation stopped.".into()),
        };
        let browser = job.request.browser;
        self.pending = None;
        let preview = preview?;
        let track = preview.track;
        let previous = session.stamp();
        let after = preview.commit(session).map_err(|error| error.to_string())?;
        if browser {
            self.revealed_track = Some(track);
        }
        Ok(after != previous)
    }
}

#[cfg(test)]
impl Jobs {
    pub(crate) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Block until the kit's worker has finished. The next pump commits it.
    pub(crate) fn wait_for_worker(&mut self) {
        if let Some(job) = &mut self.pending {
            crate::record::stepped::wait_for_result(&mut job.result);
        }
    }
}

#[cfg(test)]
pub(crate) fn pump_until_changed(jobs: &mut Jobs, ctx: &Context, session: &mut ProjectSession) {
    if !jobs.pump(ctx, session).unwrap() {
        jobs.wait_for_worker();
        assert!(
            jobs.pump(ctx, session).unwrap(),
            "factory kit did not commit"
        );
    }
}
