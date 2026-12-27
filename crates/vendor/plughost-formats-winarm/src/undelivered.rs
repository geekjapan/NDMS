//! Events a format could not deliver, counted on the processing thread and reported as warnings
//! on the thread that owns the plugin.

use std::sync::atomic::{AtomicU64, Ordering};

use plughost_core::messages::{
    UNCONVERTIBLE_OUTPUT_EVENTS, UNDELIVERED_SYSTEM_MESSAGES, UNDELIVERED_UMP,
};
use plughost_core::{Diagnostic, DiagnosticSeverity, PluginId};

/// The counts since the last report.
#[derive(Debug, Default)]
pub(crate) struct Undelivered {
    /// Output events the plugin produced that have no MIDI 1.0 form.
    unconvertible: AtomicU64,
    /// MIDI system messages sent to event ports that do not take them.
    system: AtomicU64,
    /// Universal MIDI Packets that reached the plugin in no form.
    ump: AtomicU64,
}

impl Undelivered {
    pub(crate) fn add_unconvertible(&self, count: u64) {
        add(&self.unconvertible, count);
    }

    /// Audio Units take every MIDI system message.
    #[cfg(any(feature = "vst3", feature = "clap"))]
    pub(crate) fn add_system(&self, count: u64) {
        add(&self.system, count);
    }

    pub(crate) fn add_ump(&self, count: u64) {
        add(&self.ump, count);
    }

    /// A warning for each kind counted since the last call, about `plugin`.
    pub(crate) fn take(&self, plugin: Option<&PluginId>) -> impl Iterator<Item = Diagnostic> {
        [
            (&self.unconvertible, UNCONVERTIBLE_OUTPUT_EVENTS),
            (&self.system, UNDELIVERED_SYSTEM_MESSAGES),
            (&self.ump, UNDELIVERED_UMP),
        ]
        .map(|(count, message)| {
            let count = count.swap(0, Ordering::Relaxed);
            (count > 0).then(|| {
                Diagnostic::new(
                    DiagnosticSeverity::Warning,
                    format!("{message} {count}"),
                    plugin.cloned(),
                    None,
                    None,
                    false,
                )
            })
        })
        .into_iter()
        .flatten()
    }
}

/// Adds on the processing thread, which skips the atomic write for a block with nothing to count.
fn add(counter: &AtomicU64, count: u64) {
    if count > 0 {
        counter.fetch_add(count, Ordering::Relaxed);
    }
}
