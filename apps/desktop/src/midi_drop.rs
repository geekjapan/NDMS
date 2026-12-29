// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{self, Context, Pos2, Rect, Ui};
use ndms_session::{MidiImportTarget, PreparedMidiImport, Stamp};

use crate::Desktop;

#[cfg(any(target_os = "macos", windows))]
mod native_cursor;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use native_cursor::{locate_external_drop, native_drop_position};

pub(crate) struct BrowserMidi(pub PathBuf);

pub(crate) enum MidiDrop {
    Library(PathBuf),
    Files(Vec<PathBuf>),
}

pub(crate) fn is_midi(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["mid", "midi", "smf"]
            .iter()
            .any(|kind| extension.eq_ignore_ascii_case(kind))
    })
}

pub(crate) fn take(ui: &Ui, rect: Rect) -> Option<(MidiDrop, Pos2)> {
    if !ui.is_enabled() {
        return None;
    }
    if ui.rect_contains_pointer(rect)
        && ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
        && let Some(source) = egui::DragAndDrop::payload::<BrowserMidi>(ui.ctx())
        && let Some(point) = ui.input(|input| input.pointer.latest_pos())
    {
        egui::DragAndDrop::clear_payload(ui.ctx());
        return Some((MidiDrop::Library(source.0.clone()), point));
    }
    if !ui.input(|input| input.raw.dropped_files.iter().any(is_midi_file)) {
        return None;
    }
    let point = external_drop_position(ui)?;
    if !ui.clip_rect().intersect(rect).contains(point)
        || ui.ctx().layer_id_at(point) != Some(ui.layer_id())
    {
        return None;
    }
    let paths = ui.input_mut(|input| {
        input
            .raw
            .dropped_files
            .extract_if(.., |file| is_midi_file(file))
            .filter_map(|file| file.path)
            .collect()
    });
    Some((MidiDrop::Files(paths), point))
}

fn is_midi_file(file: &egui::DroppedFile) -> bool {
    file.path.as_deref().is_some_and(is_midi)
}

pub(crate) fn external_drop_position(ui: &Ui) -> Option<Pos2> {
    #[cfg(any(target_os = "macos", windows))]
    if let Some(point) = native_drop_position(ui.ctx()) {
        return point;
    }
    ui.input(|input| {
        input
            .raw
            .events
            .iter()
            .rev()
            .find(|event| {
                matches!(
                    event,
                    egui::Event::PointerMoved(_) | egui::Event::PointerGone
                )
            })
            .and_then(|event| match event {
                egui::Event::PointerMoved(point) => Some(*point),
                _ => None,
            })
    })
}

pub(crate) struct Pending {
    target: MidiImportTarget,
    result: Receiver<Result<PreparedMidiImport, String>>,
}

impl Pending {
    pub(crate) fn shutdown(self, shutdown: &mut crate::shutdown::Shutdown) {
        shutdown.watch("MIDI import", move || {
            crate::shutdown::received(&self.result, |_| false)
        });
    }
}

impl Desktop {
    pub(crate) fn begin_midi_drop(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        target: MidiImportTarget,
        drop: MidiDrop,
    ) {
        if self.exit_approved || self.modal.is_some() {
            return;
        }
        if self.midi_drop.is_some() {
            self.status("A MIDI import is already in progress.");
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        let work = match workspace.session.prepare_midi_import(stamp, target) {
            Ok(work) => work,
            Err(error) => {
                self.error("Could not import MIDI", error);
                return;
            }
        };
        if let MidiDrop::Library(path) = &drop
            && !self.browser.can_read_browser_file(path)
        {
            self.error(
                "Could not import MIDI",
                "The file is outside its approved folder.",
            );
            return;
        }
        let (send, result) = mpsc::channel();
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("ndms-midi-import".into())
            .spawn(move || {
                let result = (|| {
                    let paths = match drop {
                        MidiDrop::Library(path) => {
                            if path.canonicalize().map_err(|error| error.to_string())? != path {
                                return Err("The file location changed since browsing.".into());
                            }
                            vec![path]
                        }
                        MidiDrop::Files(paths) => paths,
                    };
                    work.prepare(paths).map_err(|error| error.to_string())
                })();
                let _ = send.send(result);
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.midi_drop = Some(Pending { target, result });
                self.status("Importing MIDI…");
            }
            Err(error) => self.error("Could not import MIDI", error),
        }
    }

    pub(crate) fn tick_midi_drop(&mut self, ctx: &Context) {
        if self.exit_approved
            || self.recording.capturing()
            || self.pending_project_save.is_some()
            || self.modal.is_some()
        {
            return;
        }
        let Some(pending) = &self.midi_drop else {
            return;
        };
        let target = pending.target;
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("MIDI import stopped.".into()),
        };
        self.midi_drop = None;
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        match result.and_then(|prepared| {
            let track = prepared.track;
            prepared
                .commit(&mut workspace.session)
                .map(|stamp| (stamp, track))
                .map_err(|error| error.to_string())
        }) {
            Ok((stamp, track)) => {
                workspace.arrangement.select_added_track(track);
                if let MidiImportTarget::Session { scene, .. } = target {
                    self.studio.select_slot(stamp, track, scene);
                } else {
                    self.browser.remember_instrument_track(stamp, track);
                }
                self.revision_changed(ctx);
                self.status("MIDI imported");
            }
            Err(error) => self.error("Could not import MIDI", error),
        }
    }
}

#[cfg(test)]
mod tests;
