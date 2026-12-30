// SPDX-License-Identifier: AGPL-3.0-only

//! Nota keeps one window for each plug-in (PluginEditorWindow.axaml.cs at ea4778c2). The editor
//! in front answers for MIDI Learn, automation and phones. The others wait behind it and still
//! play and keep what a hand changes in them.

use super::*;

/// The editor of `device`. It borrows only these two fields.
pub(super) fn find<'a>(
    front: &'a mut Option<ActiveEditor>,
    behind: &'a mut [ActiveEditor],
    device: DeviceId,
) -> Option<&'a mut ActiveEditor> {
    front
        .iter_mut()
        .chain(behind)
        .find(|editor| editor.target.device == device)
}

impl PluginInspector {
    pub(super) fn editors(&self) -> impl Iterator<Item = &ActiveEditor> {
        self.editor.iter().chain(&self.behind)
    }

    pub(super) fn editor_on(&self, device: DeviceId) -> Option<&ActiveEditor> {
        self.editors().find(|editor| editor.target.device == device)
    }

    /// Put the editor of `device` in front. Without one, no editor is in front.
    pub(super) fn bring(&mut self, device: DeviceId) {
        if (self.editor.as_ref()).is_some_and(|editor| editor.target.device == device) {
            return;
        }
        self.behind.extend(self.editor.take());
        if let Some(index) = (self.behind.iter()).position(|editor| editor.target.device == device)
        {
            self.editor = Some(self.behind.remove(index));
        }
    }

    /// Show an editor that has just started.
    pub(super) fn add_editor(&mut self, editor: ActiveEditor) {
        self.behind.extend(self.editor.replace(editor));
    }

    pub(super) fn close_editor(&mut self, device: DeviceId) {
        self.with_editor(device, |plugins| plugins.editor = None);
    }

    /// Run `work` with the editor of `device` in front, or with none when it has no editor.
    pub(super) fn with_editor<R>(
        &mut self,
        device: DeviceId,
        work: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let front = self.editor.as_ref().map(|editor| editor.target.device);
        self.bring(device);
        let result = work(self);
        match front.filter(|front| *front != device) {
            Some(front) => self.bring(front),
            None => self.fill_front(),
        }
        result
    }

    /// The last editor behind a closed one takes its place.
    fn fill_front(&mut self) {
        if self.editor.is_none() {
            self.editor = self.behind.pop();
        }
    }

    /// Follow every open editor. This also runs while a take records.
    pub(in crate::devices_editor) fn poll_editors(
        &mut self,
        ctx: &Context,
        session: Option<&ProjectSession>,
    ) {
        let devices: Vec<_> = self.editors().map(|editor| editor.target.device).collect();
        for device in devices {
            self.with_editor(device, |plugins| plugins.poll_editor(ctx, session));
        }
        if let Some(device) = self.touched.take()
            && self.editor_on(device).is_some()
        {
            self.bring(device);
        }
    }
}

#[cfg(test)]
mod tests;
