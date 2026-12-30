// SPDX-License-Identifier: AGPL-3.0-only
// Follows Nota's ArrangementView.Automation.StartLearn at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Learn for an automation lane. It opens the plug-in's own editor, and the next control
//! moved there becomes the lane's target.

use super::*;
use crate::editor::LearnTarget;

/// The editor is asked this often, for this long after its window opened.
const TICK: Duration = Duration::from_millis(120);
const LISTEN: Duration = Duration::from_secs(30);

const OTHER_EDITOR: &str = "Another plug-in editor is open. Close it, then choose Learn again.";
const BUSY: &str = "The plug-in editor is busy. Choose Learn again in a moment.";
const UNAVAILABLE: &str = "The plug-in's editor cannot open. Check the plug-in under Devices.";

/// What the desktop keeps between the lane's menu and the touch.
#[derive(Default)]
pub(super) struct LaneLearn {
    /// This plug-in listens as soon as its editor is open.
    waiting: Option<LearnTarget>,
    pub(super) touched: Option<(LearnTarget, u32)>,
}

/// The editor worker's side of one Learn.
pub(super) struct Listener {
    until: Instant,
    next: Instant,
}

impl Listener {
    pub(super) fn start(host: &mut PluginHost) -> Result<Self, String> {
        // A control moved before Learn does not count.
        take_touch(host)?;
        let now = Instant::now();
        Ok(Self {
            until: now + LISTEN,
            next: now + TICK,
        })
    }

    /// The touched parameter, once. Learn ends with it, or after its time.
    pub(super) fn hear(
        learn: &mut Option<Self>,
        host: &mut PluginHost,
    ) -> Result<Option<u32>, String> {
        let now = Instant::now();
        let Some(listener) = learn.as_mut().filter(|listener| now >= listener.next) else {
            return Ok(None);
        };
        listener.next = now + TICK;
        let ended = now >= listener.until;
        let touched = take_touch(host)?;
        if ended || touched.is_some() {
            *learn = None;
        }
        Ok(touched)
    }
}

fn take_touch(host: &mut PluginHost) -> Result<Option<u32>, String> {
    host.take_last_touched().map_err(|error| error.to_string())
}

impl Target {
    pub(super) fn learn(&self) -> LearnTarget {
        LearnTarget {
            track: self.track,
            device: self.device,
            plugin: self.plugin,
        }
    }
}

impl crate::devices_editor::DeviceEditor {
    /// Learn was chosen in a lane's menu. Explains why when it cannot start.
    pub(crate) fn learn_lane(
        &mut self,
        session: &ProjectSession,
        target: LearnTarget,
    ) -> Result<(), &'static str> {
        let plugins = &mut self.plugins;
        plugins.learn = LaneLearn::default();
        if let Some(editor) = &mut plugins.editor {
            if editor.target.learn() != target {
                return Err(OTHER_EDITOR);
            }
            if editor.capture.is_some() || editor.mcp.is_some() {
                return Err(BUSY);
            }
            match editor.phase {
                Phase::Opening | Phase::EditorOpen => {}
                Phase::EditorClosed if supports_native_editor(target.plugin) => {
                    if editor.request.try_send(HostCommand::Reopen).is_err() {
                        return Err(BUSY);
                    }
                    editor.phase = Phase::Opening;
                }
                // Without a window of its own, the plug-in has the parameter list. The lane
                // already follows a control that moves there.
                Phase::EditorClosed | Phase::ParametersOpen => return Ok(()),
                Phase::ParametersClosed => {
                    editor.phase = Phase::ParametersOpen;
                    return Ok(());
                }
                Phase::Saving | Phase::Closing | Phase::ClosingWindow | Phase::CaptureFailed => {
                    return Err(BUSY);
                }
            }
        } else {
            let LearnTarget {
                track,
                device,
                plugin,
            } = target;
            if let Some((pending, _)) = &plugins.pending_open {
                if pending.learn() != target {
                    return Err(OTHER_EDITOR);
                }
            } else if !plugins.queue_editor(
                session,
                track,
                device,
                plugin,
                supports_native_editor(plugin),
            ) {
                return Err(UNAVAILABLE);
            }
        }
        plugins.learn.waiting = Some(target);
        Ok(())
    }

    /// Runs every frame. Starts a waiting Learn once the editor is open and hands over a touch.
    pub(crate) fn poll_lane_learn(&mut self, ctx: &Context) -> Option<(LearnTarget, u32)> {
        let plugins = &mut self.plugins;
        if let Some(target) = plugins.learn.waiting {
            let keep = match &plugins.editor {
                Some(editor) if editor.target.learn() == target => match editor.phase {
                    Phase::Opening => true,
                    Phase::EditorOpen => editor.request.try_send(HostCommand::Learn).is_err(),
                    _ => false,
                },
                Some(_) => false,
                None => plugins.pending_open.is_some(),
            };
            if keep {
                ctx.request_repaint_after(POLL);
            } else {
                plugins.learn.waiting = None;
            }
        }
        plugins.learn.touched.take()
    }
}

#[cfg(test)]
mod tests;
