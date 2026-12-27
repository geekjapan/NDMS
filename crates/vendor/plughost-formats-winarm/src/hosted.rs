//! The operations every format provides, so the helper can host a chain of mixed formats. Audio
//! retains the explicitly selected sample precision across this interface.

use crate::audio_thread::AudioThread;
use crate::errors::{Error, Repr};
use std::ffi::c_void;
use std::sync::Arc;

use plughost_core::Capabilities;
use plughost_core::PluginRef;
use plughost_core::{
    HostIdentity, ParameterInfo, PluginInfo, PluginState, PluginTiming, ProcessConfig,
};

#[cfg(all(feature = "au", target_os = "macos"))]
use crate::au;
#[cfg(feature = "clap")]
use crate::clap;
#[cfg(feature = "vst3")]
use crate::vst3;

/// Called when a plugin asks for a new editor size; returns whether the host window now has that
/// size.
pub type ResizeRequest = Box<dyn Fn(u32, u32) -> bool>;

/// Where an opened editor draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EditorView {
    /// In the host's parent view, at this size.
    Embedded {
        /// Width in the native view's coordinate system.
        width: u32,
        /// Height in the native view's coordinate system.
        height: u32,
    },
    /// In a window of the plugin's own; the host's parent view stays unused.
    Floating,
}

/// What a plugin asked of its editor window. A later request replaces one not yet served.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EditorRequest {
    /// Open the editor, or bring it to the front when it is open.
    Open,
    /// Show the open editor again.
    Show,
    /// Hide the open editor, keeping it open.
    Hide,
    /// The editor closed its own window; the host detaches it.
    Closed,
}

mod sealed {
    /// Implemented by the format plugins and processors of this crate only.
    pub trait Sealed {}
    #[cfg(feature = "vst3")]
    impl Sealed for crate::vst3::Plugin {}
    #[cfg(feature = "vst3")]
    impl Sealed for crate::vst3::Processor {}
    #[cfg(all(feature = "au", target_os = "macos"))]
    impl Sealed for crate::au::Plugin {}
    #[cfg(all(feature = "au", target_os = "macos"))]
    impl Sealed for crate::au::Processor {}
    #[cfg(feature = "clap")]
    impl Sealed for crate::clap::Plugin {}
    #[cfg(feature = "clap")]
    impl Sealed for crate::clap::Processor {}
}

/// A plugin instance, used on the thread that created it. It is sealed: the format plugins of
/// this crate implement it.
pub trait HostedPlugin: sealed::Sealed {
    /// Drains the plugin's log messages, where its format has a log callback, and the host's
    /// warnings about events it could not deliver, such as output events without a MIDI 1.0
    /// form.
    fn take_diagnostics(&self) -> plughost_core::DiagnosticBatch {
        plughost_core::DiagnosticBatch::default()
    }
    /// Drains parameter values, gestures, rescans, dirty-state and latency-change notifications.
    fn take_parameter_events(&mut self) -> plughost_core::ParameterEventBatch;
    /// Lists native factory presets or programs. The default reports unsupported.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::Unsupported` for a plugin without factory presets or programs,
    /// and when the plugin cannot list them.
    fn factory_presets(&mut self) -> Result<Vec<plughost_core::FactoryPreset>, Error> {
        Err(Error::new(Repr::FactoryPresetsUnsupported))
    }
    /// Selects a native factory preset or program. The default reports unsupported.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::Unsupported` for a plugin without factory presets or programs,
    /// `FailureKind::InvalidInput` for an ID it does not list, and when the plugin refuses the
    /// selection.
    fn select_factory_preset(
        &mut self,
        _preset: &plughost_core::FactoryPresetId,
    ) -> Result<(), Error> {
        Err(Error::new(Repr::FactoryPresetsUnsupported))
    }
    /// Lists the user presets the plugin keeps itself: an Audio Unit's `userPresets` when it
    /// supports them. A plugin without any, and the default, gives none.
    ///
    /// # Errors
    ///
    /// Fails when the plugin cannot list them, and when its list is not valid: more than
    /// [`plughost_core::MAX_FACTORY_PRESETS`], or a number twice or not negative.
    fn user_presets(&mut self) -> Result<Vec<plughost_core::UserPreset>, Error> {
        Ok(Vec::new())
    }
    /// Selects one of the plugin's user presets by its number. The default reports unsupported.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::Unsupported` for a plugin without user presets,
    /// `FailureKind::InvalidInput` for a number it does not list, and when the plugin does not
    /// select the preset.
    fn select_user_preset(&mut self, _number: i64) -> Result<(), Error> {
        Err(Error::new(Repr::UserPresetsUnsupported))
    }
    /// Saves the data of one of the plugin's factory programs, as [`HostedPlugin::factory_presets`]
    /// names it: what the program holds, whether or not it is selected. VST3 allows this only
    /// before the plugin is prepared. The default reports unsupported.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::Unsupported` for a plugin that gives no data of the program's
    /// list (VST3's `IProgramListData`), `FailureKind::InvalidInput` for a program it does not
    /// list or a prepared plugin, and `FailureKind::State` when the plugin cannot save the data
    /// or it is over [`plughost_core::MAX_STATE_BYTES`].
    fn program_data(
        &mut self,
        _program: &plughost_core::FactoryPresetId,
    ) -> Result<Vec<u8>, Error> {
        Err(Error::new(Repr::ProgramDataUnsupported))
    }
    /// Replaces the data of one of the plugin's factory programs with data
    /// [`HostedPlugin::program_data`] saved. VST3 allows this only before the plugin is prepared.
    /// The plugin applies it when the program is selected, and may apply it at once to the
    /// program it has selected. The default reports unsupported.
    ///
    /// # Errors
    ///
    /// As [`HostedPlugin::program_data`], with `FailureKind::InvalidInput` for data over
    /// [`plughost_core::MAX_STATE_BYTES`], and `FailureKind::State` when the plugin refuses the
    /// data.
    fn set_program_data(
        &mut self,
        _program: &plughost_core::FactoryPresetId,
        _data: &[u8],
    ) -> Result<(), Error> {
        Err(Error::new(Repr::ProgramDataUnsupported))
    }
    /// Loads a provider-discovered preset by native location and optional load key.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::Unsupported` for a format without preset discovery, and when the
    /// plugin refuses the preset.
    fn load_discovered_preset(
        &mut self,
        _location: &plughost_core::PresetLocation,
        _load_key: Option<&str>,
    ) -> Result<(), Error> {
        Err(Error::new(Repr::PresetDiscoveryUnsupported))
    }
    /// Reads native audio bus metadata in input-then-output order, retaining native indices.
    ///
    /// # Errors
    ///
    /// Fails when the plugin refuses or cannot answer; [`Error::kind`] tells why.
    fn audio_buses(&mut self) -> Result<Vec<plughost_core::AudioBusInfo>, Error>;
    /// Native event ports in both directions, inputs first.
    ///
    /// # Errors
    ///
    /// Fails when the plugin refuses or cannot answer; [`Error::kind`] tells why.
    fn event_ports(&mut self) -> Result<Vec<plughost_core::EventPortInfo>, Error>;
    /// Lists named native bus configurations when the format supports them. A CLAP plugin that
    /// has configurations but cannot describe their ports (`audio-ports-config` without
    /// `audio-ports-config-info`) fails with an unsupported-audio error.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::Unsupported` for configurations the plugin cannot describe, and
    /// when the plugin cannot list them.
    fn audio_configurations(&mut self) -> Result<Vec<plughost_core::AudioConfiguration>, Error>;
    /// Applies explicit audio and event bus configuration and returns the resulting bus metadata.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for a configuration that is not valid, and with
    /// `FailureKind::Configuration` when the plugin refuses it; [`Error::kind`] tells why.
    fn prepare_audio(
        &mut self,
        config: &plughost_core::AudioConfig,
    ) -> Result<Vec<plughost_core::AudioBusInfo>, Error>;
    /// Queries native bypass support and its current state.
    ///
    /// # Errors
    ///
    /// Fails when the plugin refuses or cannot answer; [`Error::kind`] tells why.
    fn bypass(&mut self) -> Result<plughost_core::BypassState, Error>;
    /// Requests native bypass; it does not implement a host-side dry signal path, which a chain
    /// in the helper provides as host bypass.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::Unsupported` for a plugin without native bypass, and when it
    /// refuses the change.
    fn set_bypass(&mut self, enabled: bool) -> Result<(), Error>;
    /// Metadata identifying this loaded plugin instance.
    fn info(&self) -> &PluginInfo;
    /// Queries the instance for currently available native features.
    ///
    /// # Errors
    ///
    /// Fails when the plugin refuses or cannot answer; [`Error::kind`] tells why.
    fn capabilities(&mut self) -> Result<Capabilities, Error>;
    /// Prepares processing with the main input and output buses that `config` describes;
    /// [`Self::prepare_audio`] configures every bus.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for a configuration that is not valid, and with
    /// `FailureKind::Configuration` when the plugin refuses it; [`Error::kind`] tells why.
    fn prepare(&mut self, config: &ProcessConfig) -> Result<(), Error>;
    /// A handle that processes this plugin from another thread.
    fn processor(&self) -> Box<dyn BlockProcessor>;
    /// Makes the audio-thread calls this plugin needs between blocks on `thread`, the thread
    /// that runs its [`BlockProcessor`] (see [`AudioThread`]).
    fn set_audio_thread(&mut self, _thread: Arc<dyn AudioThread>) {}
    /// Reads the prepared plugin's timing on this thread, which is what its processor reports
    /// until the next read: the tail the plugin reports now, and the latency it was activated
    /// with, with a change it announced pending until it is prepared again or reset.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::NotPrepared` before the plugin is prepared, and when it cannot
    /// report its timing.
    fn timing(&self) -> Result<PluginTiming, Error>;
    /// The timing a change the plugin announced to this thread brings, read without waiting for
    /// its processing, which takes it with its next block; `None` when it announced none since
    /// the timing was last read, or the timing cannot be read. Version 2 Audio Units announce
    /// changes so ([`Self::timing_announced`]), and a CLAP plugin announces its restart requests,
    /// which it may make between blocks. A CLAP plugin's tail is read on its audio thread after
    /// the block in which it announced a change, and a CLAP or VST3 plugin's latency change waits
    /// for it to be prepared again, so every other change answers `None`.
    /// Use [`Self::timing`] for a fresh read, which the plugin is not asked for otherwise but as
    /// it is prepared or reset, or given a state.
    fn poll_timing(&self) -> Option<PluginTiming> {
        None
    }
    /// Whether the plugin announced a changed latency or tail since [`Self::timing`] or
    /// [`Self::poll_timing`] last read the timing, so that a caller reads it now. Only version 2
    /// Audio Units announce it this way, with `kAudioUnitProperty_Latency` and
    /// `kAudioUnitProperty_TailTime` notifications; every other plugin answers `false`.
    fn timing_announced(&self) -> bool {
        false
    }
    /// Each parameter with its current normalized value, clamped to `0..=1`, or `None` when the
    /// plugin does not give one, or gives one or a range that is not finite.
    fn parameters(&mut self) -> Vec<(ParameterInfo, Option<f64>)>;
    /// One parameter's current normalized value, as [`Self::parameters`] gives it, without
    /// reading the others.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for an unknown parameter.
    fn parameter_value(&mut self, id: u64) -> Result<Option<f64>, Error>;
    /// The parameter the plugin names for `function`, by its ID, or `None` when it names none.
    /// Only VST3 plugins name parameters so, with `IParameterFunctionName`; others answer
    /// `None`.
    ///
    /// # Errors
    ///
    /// Fails when the plugin cannot answer; [`Error::kind`] tells why.
    fn parameter_for_function(
        &mut self,
        _function: plughost_core::ParameterFunction,
    ) -> Result<Option<u64>, Error> {
        Ok(None)
    }
    /// The parameter that takes the place of parameter `old` of `old_class`, a class this one
    /// replaces, by its ID, or `None` when the plugin names none. Only VST3 plugins name one, with
    /// `IRemapParamID`; others answer `None`.
    ///
    /// # Errors
    ///
    /// Fails when the plugin cannot answer; [`Error::kind`] tells why.
    fn compatible_parameter(
        &mut self,
        _old_class: &plughost_core::PluginId,
        _old: u64,
    ) -> Result<Option<u64>, Error> {
        Ok(None)
    }
    /// The plugin's remote controls pages, in its order. Only CLAP plugins give pages, with
    /// `remote-controls`; others give none. A plugin that changes them records
    /// `ParameterEvent::RemoteControlsChanged`.
    ///
    /// # Errors
    ///
    /// Fails when the plugin cannot answer; [`Error::kind`] tells why.
    fn remote_control_pages(&mut self) -> Result<Vec<plughost_core::RemoteControlPage>, Error> {
        Ok(Vec::new())
    }
    /// Tells the plugin the track it plays on, or that it plays on none it is told of: a CLAP
    /// plugin through `track-info`, a VST3 plugin through `IInfoListener`, and an Audio Unit
    /// the track's name alone, as its context name. A plugin without the interface is told
    /// nothing, and one that refuses it goes on as it was. The name is not checked here: a CLAP
    /// plugin gets it cut at a NUL or at [`plughost_core::TRACK_NAME_BYTES`], the others whole,
    /// where [`plughost_core::InputError::TrackName`] is what a chain refuses.
    fn set_track_info(&mut self, _track: Option<&plughost_core::TrackInfo>) {}
    /// Gives an Audio Unit `quality` as its render quality (`kAudioUnitProperty_RenderQuality`),
    /// which it may trade against CPU. The unit's range is 0 to
    /// [`plughost_core::MAX_RENDER_QUALITY`]; a higher `quality` is given as it is, where a chain
    /// refuses it. Other formats have no render quality and are given nothing.
    fn set_render_quality(&mut self, _quality: u8) {}
    /// Reads native units, grouping, flags, and value-range metadata for a parameter.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for an unknown parameter, and when the plugin
    /// cannot describe it.
    fn parameter_details(&mut self, id: u64) -> Result<plughost_core::ParameterDetails, Error>;
    /// Reads a bounded page of native labels and values; does not edit the parameter.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for an unknown parameter or a page that is not
    /// valid, and when the plugin cannot list the choices.
    fn parameter_choices(
        &mut self,
        id: u64,
        start: u64,
        count: u32,
    ) -> Result<plughost_core::ParameterChoicePage, Error> {
        crate::parameter_choices::read(self, id, start, count)
    }
    /// Changes a parameter the way an edit in the plugin's editor does.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for an unknown parameter or a value outside
    /// `0..=1`, and when the plugin refuses; [`Error::kind`] tells why.
    fn set_parameter(&mut self, id: u64, value: f64) -> Result<(), Error>;
    /// Formats a normalized value using the plugin's native display conversion.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for an unknown parameter or a value outside
    /// `0..=1`, and when the plugin refuses; [`Error::kind`] tells why.
    fn parameter_text(&mut self, id: u64, value: f64) -> Result<String, Error>;
    /// Parses native display text to a normalized value without editing the parameter.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for an unknown parameter or text the plugin does
    /// not parse, and when the plugin cannot convert it.
    fn parameter_from_text(&mut self, id: u64, text: &str) -> Result<f64, Error>;
    /// Converts a normalized parameter value to native units.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for an unknown parameter or a value outside
    /// `0..=1`, and when the plugin refuses; [`Error::kind`] tells why.
    fn parameter_to_plain(&mut self, id: u64, value: f64) -> Result<f64, Error>;
    /// Converts native parameter units to a normalized value.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for an unknown parameter or a value that is not
    /// finite, and when the plugin cannot convert it.
    fn parameter_to_normalized(&mut self, id: u64, plain: f64) -> Result<f64, Error>;
    /// Saves the state, after pending edits reach the processor.
    ///
    /// Some plugins take edits only with audio. When edits that no block has carried are waiting, a
    /// VST3 plugin therefore processes one silent frame first, whose output is dropped and which
    /// moves its tails and modulation by that frame, and so does a prepared CLAP plugin that
    /// ignored them in `params.flush`. While restarts are deferred, as for a realtime stream
    /// ([`BlockProcessor::defer_restart`]), this waits up to two of the longest blocks for a block
    /// to bring them instead. A CLAP plugin that ignores them has them in its state only once it is
    /// prepared.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::Unsupported` for a plugin that cannot save its state, and when
    /// saving fails or the state is over the size limit.
    fn save_state(&mut self, purpose: plughost_core::StatePurpose) -> Result<PluginState, Error>;
    /// Restores opaque native state for this plugin identity and the requested context.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::StateMismatch` for a state of another plugin class,
    /// `FailureKind::InvalidInput` for one over the size limit, and when the plugin refuses it.
    fn restore_state(
        &mut self,
        state: &PluginState,
        purpose: plughost_core::StatePurpose,
    ) -> Result<(), Error>;
    /// Clears internal audio state (tails, delay lines), keeping settings.
    ///
    /// # Errors
    ///
    /// Fails when the plugin refuses or cannot answer; [`Error::kind`] tells why.
    fn reset(&mut self) -> Result<(), Error>;
    /// Opens the editor in `parent` (`NSView` on macOS, `HWND` on Windows), or in its own window
    /// when the plugin draws only there.
    ///
    /// # Safety
    ///
    /// `parent` must be a valid native view that outlives the editor.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::Unsupported` for a plugin without an editor, and when the editor
    /// cannot open.
    unsafe fn open_editor(
        &mut self,
        parent: *mut c_void,
        resize: ResizeRequest,
    ) -> Result<EditorView, Error>;
    /// Closes and detaches this instance's editor, if open.
    fn close_editor(&mut self);
    /// Tells the open editor that its window was shown or hidden.
    fn set_editor_visible(&mut self, _visible: bool) {}
    /// The plugin's latest editor request since the last call.
    #[must_use]
    fn take_editor_request(&mut self) -> Option<EditorRequest> {
        None
    }
    /// Whether the editor accepts host-requested resizing. The default is false.
    fn editor_can_resize(&mut self) -> bool {
        false
    }
    /// Whether the editor and the panels it opens run in an app extension's process rather than
    /// this one, as those of an AUv3 unit loaded out of process do. The default is false.
    fn editor_in_extension(&self) -> bool {
        false
    }
    /// Offers the size the user dragged the editor window to; returns the size the editor took,
    /// or `None` when the editor keeps its own size.
    fn resize_editor(&mut self, _width: u32, _height: u32) -> Option<(u32, u32)> {
        None
    }
    /// The size the open editor reports when asked now (VST3 `IPlugView::getSize`, CLAP
    /// `gui.get_size`, an Audio Unit view's frame), which after a resize may differ from the size
    /// it took. `None` when no editor is open or the format has no such question.
    fn editor_size(&mut self) -> Option<(u32, u32)> {
        None
    }
    /// Sends a Windows monitor scale to an editor that supports explicit scaling, returning
    /// its resulting size in physical pixels. Other editors keep their own size. On Linux it
    /// keeps the desktop's scale for the editors opened from then on, which take it before they
    /// attach, and returns `None`; on macOS it does nothing and returns `None`.
    fn set_editor_scale(&mut self, scale: f64) -> Option<(u32, u32)> {
        let _ = scale;
        None
    }
    /// Serves requests the plugin made of the owning thread (callbacks, timers). Call it
    /// regularly from that thread's event loop.
    fn idle(&mut self) {}
}

/// Processes a plugin from a processing thread. It is sealed: the format processors of this crate
/// implement it.
pub trait BlockProcessor: sealed::Sealed + Send {
    /// Processes one block in the prepared precision. `events` are in offset order, inside the
    /// block, on active native event input ports by index. `produced` is replaced with the
    /// plugin's output events in offset order, on native event output ports by index; pass
    /// `Events::for_block()` to process without allocating for them.
    ///
    /// The plugin's output in one block is held to [`plughost_core::MAX_BLOCK_EVENTS`] events and
    /// [`plughost_core::MAX_BLOCK_SYSEX_BYTES`] system exclusive bytes. Within that room a place
    /// is kept for the release of each note and sustain or sostenuto pedal the plugin's output
    /// holds; once only those places are left, further note ons, pressed pedals and other events
    /// are refused, while note offs, pedal releases and all notes off of what it holds go out at
    /// their offsets. [`Self::take_refused_events`] counts the refused events.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for buffers, automation or events that do not fit
    /// the block or the preparation, `FailureKind::NotPrepared` before the plugin is prepared,
    /// and when the plugin fails the block.
    fn process_audio_f32(
        &self,
        context: &plughost_core::BlockContext,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        automation: &[plughost_core::ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), Error>;
    /// Processes f64 audio with the event, automation, and capacity contracts of [`Self::process_audio_f32`].
    ///
    /// # Errors
    ///
    /// As [`Self::process_audio_f32`].
    fn process_audio_f64(
        &self,
        context: &plughost_core::BlockContext,
        input: &[&[f64]],
        output: &mut [&mut [f64]],
        automation: &[plughost_core::ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), Error>;
    /// How many output events the blocks processed since the last call refused for want of room
    /// (see [`Self::process_audio_f32`]). Call it on the processing thread; it allocates nothing.
    fn take_refused_events(&self) -> u64;
    /// The timing the owning thread last read (see [`HostedPlugin::timing`]), without calling the
    /// plugin.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::NotPrepared` before the plugin is prepared.
    fn timing(&self) -> Result<PluginTiming, Error>;
    /// Whether a native restart request prevents further processing until re-preparation, or,
    /// for an Audio Unit whose extension the system invalidated, until a new instance replaces
    /// it.
    fn restart_required(&self) -> bool {
        false
    }
    /// Lets blocks go on with the current activation while a VST3 or CLAP restart request waits,
    /// as a realtime stream needs, instead of failing with `FailureKind::RestartRequired`. The
    /// request stays reported by [`Self::restart_required`] and the timing until the owning
    /// thread prepares the plugin again. Off until enabled; formats without such requests ignore
    /// it.
    fn defer_restart(&self, deferred: bool) {
        let _ = deferred;
    }
    /// Passes the MIDI controllers in later blocks' events that a VST3 plugin's MIDI mapping
    /// does not assign to its MIDI learn (`IMidiLearn::onLiveMIDIControllerInput`), as input a
    /// player gives live: enable it for events from a MIDI input device, not for events from a
    /// sequence, which a plugin in MIDI learn mode would learn too. The processing thread queues each
    /// controller (control changes, channel pressure and pitch bend, by VST3 controller number)
    /// without allocating, and [`HostedPlugin::idle`] passes them on the
    /// thread that owns the plugin, once for each event bus, channel and controller that came
    /// since the last call. Controllers beyond the 256 a queue holds between two idle calls are
    /// dropped, and counted in a warning of [`HostedPlugin::take_diagnostics`]. The setting is
    /// the plugin's: every processor of the same plugin shares it. Off until enabled; plugins
    /// without MIDI learn and other formats ignore it.
    fn set_midi_learn(&self, enabled: bool) {
        let _ = enabled;
    }
    /// Turns MPE on or off for later blocks, as
    /// [`Process::set_mpe`](plughost_core::render::Process::set_mpe) describes. Off until enabled.
    fn set_mpe(&self, enabled: bool) {
        let _ = enabled;
    }
    /// The MPE zones and bend ranges the event inputs follow, as configuration messages set
    /// them, for a fresh instance of the plugin to take with [`BlockProcessor::set_mpe_zones`].
    /// For the plughost helper only, outside semver.
    #[doc(hidden)]
    fn mpe_zones(&self) -> MpeZones {
        MpeZones::default()
    }
    /// Takes the MPE zones of another instance, which this one keeps when it is prepared again
    /// and until MPE is turned on or off. For the plughost helper only, outside semver.
    #[doc(hidden)]
    fn set_mpe_zones(&self, zones: &MpeZones) {
        let _ = zones;
    }
    /// Whether [`BlockProcessor::stage_ramps`] takes ramp segments of the plugin's continuous
    /// parameters, which its format interpolates between the two ends of each. For the plughost
    /// helper only, outside semver.
    #[doc(hidden)]
    fn takes_ramps(&self) -> bool {
        false
    }
    /// Gives the next block, the next call of [`Self::process_audio_f32`] or
    /// [`Self::process_audio_f64`], ramp segments beside its points, as a render gives them to
    /// [`plughost_core::render::Process::process_ramped`]; each segment's slot is ignored. That
    /// block takes them whether it succeeds or fails. For the plughost helper only, outside
    /// semver.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for segments a processor that does not
    /// [take them](Self::takes_ramps) is given.
    #[doc(hidden)]
    fn stage_ramps(&self, ramps: &[plughost_core::render::AutomationRamp]) -> Result<(), Error> {
        if ramps.is_empty() {
            Ok(())
        } else {
            Err(Error::from(plughost_core::InputError::Automation))
        }
    }
}

/// The MPE zones a processor's event inputs follow, from [`BlockProcessor::mpe_zones`]. For the
/// plughost helper only, outside semver.
#[doc(hidden)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MpeZones(pub(crate) Vec<[(u8, f64, f64); 2]>);

/// Loads the plugin class `plugin` names, in this process.
///
/// # Safety
///
/// The plugin's code runs in this process unchecked and can corrupt or end it. Load only
/// trusted plugins, or load them in a separate process as `plughost`'s helper does.
///
/// # Errors
///
/// Fails with `FailureKind::InvalidInput` for an invalid `host`, `FailureKind::Unsupported`
/// for a format this build does not host, `FailureKind::NotFound` for a class the bundle does
/// not list, and when the bundle does not load or the plugin does not initialize.
pub unsafe fn load(
    plugin: &PluginRef,
    host: &HostIdentity,
) -> Result<Box<dyn HostedPlugin>, Error> {
    host.validate()?;
    // A VST3 or CLAP reference always has a bundle; an Audio Unit one may have one.
    match (plugin.id().format(), plugin.bundle()) {
        #[cfg(feature = "vst3")]
        (plughost_core::PluginFormat::Vst3, Some(bundle)) => {
            // SAFETY: the caller accepts running the plugin's code.
            let module = unsafe { vst3::Module::load_with_host(bundle, host) }?;
            let class_id = plugin.id().class_id().as_str();
            Ok(Box::new(vst3::Plugin::new(&module, class_id, host)?))
        }
        #[cfg(all(feature = "au", target_os = "macos"))]
        (plughost_core::PluginFormat::AudioUnit, bundle) => {
            let class_id = plugin.id().class_id().as_str();
            let plugin = match bundle {
                // SAFETY: the caller accepts running the plugin's code.
                Some(bundle) => unsafe { au::Plugin::from_bundle(bundle, class_id) },
                // SAFETY: the caller accepts running the plugin's code.
                None => unsafe { au::Plugin::new(class_id) },
            }?;
            Ok(Box::new(plugin))
        }
        #[cfg(feature = "clap")]
        (plughost_core::PluginFormat::Clap, Some(bundle)) => {
            // SAFETY: the caller accepts running the plugin's code.
            let entry = unsafe { clap::Entry::load(bundle) }?;
            let class_id = plugin.id().class_id().as_str();
            Ok(Box::new(clap::Plugin::new(&entry, class_id, host)?))
        }
        (format, _) => Err(Error::new(Repr::UnsupportedFormat(format))),
    }
}
