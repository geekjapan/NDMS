// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::BTreeMap;

use eframe::egui::{self, Button, ComboBox, RichText, ScrollArea, Ui};
pub(crate) use ndms_session::pristine_instrument;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, Stamp, TrackId};
use serde_json::Value;

use crate::browser::device_drop;
use crate::settings::Language;
use crate::theme::{self, PANEL};
use crate::workspace_ui::documentation;

mod aurora;
mod bass;
#[cfg(test)]
mod card_colour_tests;
#[cfg(test)]
mod card_tests;
mod clipboard;
mod compare;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod controller_focus;
mod custom;
mod effect_panel;
use effect_panel::preview::Audition;
pub(crate) use effect_panel::{
    Request as EffectRequest,
    preview::{audition, insert_id, lane_target, node_id, rack_macros},
    take_effect_previews,
};
mod envelope;
mod external_midi;
pub(crate) mod factory_kits;
mod fields;
pub(crate) mod filter_graph;
mod flux;
mod following;
mod grain;
mod master;
mod parameters;
pub(crate) use parameters::{
    automation_parameters, graph_entry, instrument_level_name, rack_effect_parameters,
};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) use parameters::{
    learnable_effect_parameters, learnable_parameters, surface_parameters,
};
mod consort;
mod keys;
mod midi_panel;
mod mosaic;
pub(crate) use mosaic::{
    FileImport as MosaicFileImport, open as open_sample, show_mapping as show_mosaic_mapping,
    take_audition as take_mosaic_audition, take_pack_install as take_mosaic_pack_install,
};
mod operator;
mod pendulum;
mod pentad;
mod physical;
#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod plugins;
mod racks;
mod range_bar;
pub(crate) use racks::take_drum_audition;
#[cfg(test)]
#[path = "devices_editor/replacement_tests.rs"]
mod replacement_tests;
mod rhythm;
mod sampler;
pub(crate) use sampler::FileDrop as SamplerFileDrop;
mod selection;
pub(crate) mod sidechain;
mod synth;
mod transfer;
pub(crate) use transfer::TrackDrop;
mod twin;
mod volt;
pub(crate) use volt::wheel::VoltBendPreview;
mod window;
mod xl;
use compare::Compare;
pub(crate) use compare::CompareEdit;
use parameters::{AutomationEditor, parameter_groups, parameters, patch};
pub(crate) use racks::RackChild;
use racks::{RackInspector, rack_kind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModularCardSize {
    Xs,
    Small,
    Large,
}

impl ModularCardSize {
    pub(crate) fn has_small(stage: DeviceKind, value: &Value) -> bool {
        let card = |kind| builtin_kind(stage, value) == Some(kind);
        if value["pluginId"].is_string() || card(-1) {
            return true;
        }
        match stage {
            DeviceKind::Audio => {
                card(19) || builtin_kind(stage, value).is_some_and(effect_panel::supports_compact)
            }
            DeviceKind::Midi => builtin_kind(stage, value).and_then(midi_kind).is_some(),
            DeviceKind::Instrument => card(volt::KIND),
        }
    }
}

const EXTERNAL_MIDI_KIND: i32 = 19;

#[derive(Clone)]
pub(crate) struct HostedFocus {
    pub(crate) stamp: Stamp,
    pub(crate) track: TrackId,
    pub(crate) device: DeviceId,
    pub(crate) plugin: ndms_session::PluginId,
    pub(crate) parameter: u32,
    pub(crate) name: String,
    pub(crate) normalized: f64,
}

impl HostedFocus {
    pub(crate) fn owner(&self) -> Option<TrackId> {
        (self.track != TrackId::MASTER).then_some(self.track)
    }
}

pub(crate) fn parameter_device(
    session: &ProjectSession,
    track: TrackId,
    device: DeviceId,
    plugin: ndms_session::PluginId,
) -> Option<(Option<usize>, &serde_json::Value)> {
    session.hosted_device(track, device, plugin)
}

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[derive(Clone, Copy)]
pub(crate) struct RackHostedRequest {
    pub stamp: Stamp,
    pub track: TrackId,
    pub rack: DeviceId,
    pub rack_slot: Option<usize>,
    pub address: ndms_session::RackHostedAddress,
    pub plugin: ndms_plugins::PluginId,
    pub enabled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostedProcessing {
    Allow,
    AllowAndEnable,
    Revoke,
}

#[derive(Clone)]
pub(crate) struct HostedApproval {
    pub(crate) stamp: Stamp,
    pub(crate) track: TrackId,
    pub(crate) device: DeviceId,
    pub(crate) plugin_id: ndms_plugins::PluginId,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) binary: Option<ndms_plugins::ApprovedBinary>,
}

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BinarySelection {
    pub(crate) stamp: Stamp,
    /// The track that asked. Only a review on the settings page has none.
    pub(crate) track: Option<TrackId>,
    pub(crate) format: ndms_plugins::BinaryFormat,
    pub(crate) expected: Option<ndms_plugins::PluginId>,
    pub(crate) from_settings: bool,
}

pub(crate) struct EffectTarget {
    pub(crate) stamp: Stamp,
    pub(crate) track: TrackId,
    pub(crate) device: DeviceId,
    pub(crate) slot: usize,
    pub(crate) request: EffectRequest,
}

#[derive(Default)]
pub(crate) struct DeviceEditor {
    #[cfg(test)]
    pub(crate) palette_catalog_fixture: Vec<ndms_plugins::PluginDescriptor>,
    selected: Option<DeviceId>,
    pub(crate) effect_request: Option<EffectTarget>,
    reveal: Option<DeviceId>,
    /// The key after the last device asks the window for the browser's effect search.
    find_effect: bool,
    selection: selection::ChainSelection,
    last_header_click: Option<DeviceId>,
    windows: window::Windows,
    compare: Compare,
    instrument_menu: Option<(Stamp, TrackId, Option<InstrumentMenu>)>,
    instrument_transfer: Option<transfer::InstrumentTransfer>,
    transfers: transfer::Transfers,
    instrument_values: Option<InstrumentValues>,
    /// The controls that running instrument plug-ins offer to CV cables.
    pub(crate) cv_ports: crate::studio::CvPorts,
    aurora: aurora::Editor,
    sampler: sampler::Editor,
    rhythm_waveform: sampler::source::Source,
    mosaic: mosaic::Editor,
    external: external_midi::Editor,
    pub(crate) device_meters: Option<crate::playback::DeviceMeters>,
    /// Where the song stands, in beats.
    pub(crate) playhead: f64,
    /// The beat that an instrument's controls show their lanes at.
    followed: f64,
    pub(crate) rack_plugin_visibility: crate::settings::plugin_visibility::Visibility,
    grain: grain::Editor,
    automation_support: Option<AutomationSupport>,
    automation: AutomationEditor,
    racks: RackInspector,
    modular_racks: BTreeMap<DeviceId, RackInspector>,
    modular_track: Option<(Stamp, TrackId)>,
    custom: custom::Inspector,
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    plugins: plugins::PluginInspector,
}

#[cfg(not(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
impl DeviceEditor {
    pub(crate) fn poll_lane_learn(
        &mut self,
        _ctx: &egui::Context,
    ) -> Option<(crate::editor::LearnTarget, u32)> {
        None
    }

    pub(crate) fn learn_lane(
        &mut self,
        _session: &ProjectSession,
        _target: crate::editor::LearnTarget,
    ) -> Result<(), &'static str> {
        Err("This system has no plug-in editors.")
    }
}

impl DeviceEditor {
    pub(crate) fn take_find_effect(&mut self) -> bool {
        std::mem::take(&mut self.find_effect)
    }

    pub(crate) fn take_hosted_focus(&mut self) -> Option<HostedFocus> {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        return self.plugins.focus.take();

        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        None
    }

    pub(crate) fn browser_plugin_catalog(
        &self,
        generation: u64,
    ) -> Vec<ndms_plugins::PluginDescriptor> {
        #[cfg(test)]
        if !self.palette_catalog_fixture.is_empty() {
            return self.palette_catalog_fixture.clone();
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        return self.plugins.browser_catalog(generation);

        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        {
            let _ = generation;
            Vec::new()
        }
    }
}

struct InstrumentValues {
    stamp: Stamp,
    track: Option<TrackId>,
    values: Option<Result<Vec<f32>, String>>,
}

#[derive(Default)]
struct CardLayout {
    dock: Option<window::DockControls>,
    in_window: bool,
    volt_view: Option<(usize, bool)>,
    modular_small: Option<bool>,
    xl: bool,
}

struct AutomationSupport {
    stamp: Stamp,
    device: DeviceId,
    parameters: Result<Vec<usize>, String>,
}

#[cfg(not(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
impl DeviceEditor {
    pub(crate) fn remote_plugin(
        &self,
        _session: &ProjectSession,
    ) -> Option<crate::connections::LoadedPlugin> {
        None
    }

    pub(crate) fn watch_remote_plugin(
        &mut self,
        _session: &ProjectSession,
        _watched: &[(DeviceId, u32)],
    ) {
    }

    pub(crate) fn turn_remote_plugin(
        &mut self,
        _ctx: &egui::Context,
        _session: &ProjectSession,
        _moves: &[ndms_remote::PhoneMove],
    ) {
    }
}

#[derive(Clone, Copy)]
struct Card<'a> {
    id: DeviceId,
    stage: DeviceKind,
    slot: usize,
    value: &'a Value,
}

#[cfg(not(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
impl DeviceEditor {
    pub(crate) const MCP_PLUGINS_AVAILABLE: bool = false;

    pub(crate) fn plugin_approval_revision(&self) -> u64 {
        0
    }

    pub(crate) fn hosted_sidechain_name(&self, _generation: u64, _row: &Value) -> Option<&str> {
        None
    }

    pub(crate) fn has_plugin_editor(&self) -> bool {
        false
    }

    pub(crate) fn has_live_moves(&self) -> bool {
        false
    }

    pub(crate) fn undo_live_moves(&mut self) {}

    pub(crate) fn follow_automation_recording(&mut self, _writing: bool) {}

    pub(crate) fn take_recorded_moves(&mut self) -> Vec<Command> {
        Vec::new()
    }

    pub(crate) fn begin_project_snapshot(
        &mut self,
        _session: &ProjectSession,
    ) -> Result<bool, String> {
        Ok(false)
    }

    pub(crate) fn poll_project_snapshot(
        &mut self,
        _ctx: &egui::Context,
        _session: Option<&mut ProjectSession>,
    ) -> std::task::Poll<Result<Option<crate::playback::GraphChange>, String>> {
        unreachable!("plug-in editors are unavailable on this platform")
    }

    pub(crate) fn finish_project_snapshot(
        &mut self,
        _session: Option<&ProjectSession>,
        _captured: bool,
    ) {
    }

    pub(crate) fn editor_input(
        &mut self,
        _ctx: &egui::Context,
        _layout: Option<&[Option<i32>]>,
    ) -> Option<Vec<ndms_plugins::EditorKeyEvent>> {
        None
    }

    pub(crate) fn mcp_plugin_catalog(&self, _generation: u64) -> Vec<ndms_mcp::ApprovedPlugin> {
        Vec::new()
    }

    pub(crate) fn share_mcp_parameters(
        &self,
        _session: &ProjectSession,
        _playback: &crate::playback::Playback,
        _catalog: &mut [ndms_mcp::ApprovedPlugin],
    ) {
    }

    pub(crate) fn pending_mcp_parameters(&self) -> bool {
        false
    }

    pub(crate) fn cancel_mcp_parameters(&mut self) {}

    pub(crate) fn poll_mcp_parameters(
        &mut self,
        _session: &mut ProjectSession,
        _busy: bool,
    ) -> bool {
        false
    }
    pub(crate) fn start_mcp_parameters(
        &mut self,
        request: ndms_mcp::HostRequest,
        session: &ProjectSession,
    ) {
        request.finish(
            Err(ndms_mcp::HostRequestError::Unavailable),
            session.stamp(),
        );
    }

    pub(crate) fn mcp_plugin_editor(
        &mut self,
        request: ndms_mcp::HostRequest,
        session: &ProjectSession,
    ) {
        request.finish(
            Err(ndms_mcp::HostRequestError::Unavailable),
            session.stamp(),
        );
    }
}

pub(crate) enum DeviceEditorEdit {
    Compare(CompareEdit),
    HostedState {
        commands: Vec<Command>,
        plugin: ndms_session::PluginId,
        changed: Vec<u32>,
    },
}

impl DeviceEditorEdit {
    pub(crate) fn apply(
        &self,
        session: &mut ProjectSession,
    ) -> Result<Stamp, ndms_session::SessionError> {
        match self {
            Self::Compare(edit) => edit.apply(session),
            Self::HostedState {
                commands,
                plugin,
                changed,
            } => session.apply_manual_hosted_snapshot(session.stamp(), commands, *plugin, changed),
        }
    }
}

impl DeviceEditor {
    pub(crate) fn clear_compare(&mut self) {
        self.compare = Compare::default();
    }

    pub(crate) fn reset_project(&mut self) {
        self.clear_compare();
        self.select_one(None);
        self.reveal = None;
        self.instrument_menu = None;
        self.grain = grain::Editor::default();
        self.external = external_midi::Editor::default();
        self.close_windows();
    }

    pub(crate) fn reveal_manual_device(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        stage: DeviceKind,
        kind: i32,
    ) -> bool {
        let Some(row) = session.track_index(track) else {
            return false;
        };
        let chain = stage_values(&session.document().manifest()["tracks"][row], stage);
        let Some(slot) = chain.iter().position(|value| {
            !value["pluginId"].is_string() && builtin_kind(stage, value) == Some(kind)
        }) else {
            return false;
        };
        self.reveal = session.device_id_at_track_index(row, stage, slot);
        self.reveal.is_some()
    }

    pub(crate) fn reveal_from_mixer(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        device: Option<DeviceId>,
        open_native: bool,
    ) -> bool {
        let Some(index) = session.track_index(track) else {
            return false;
        };
        let node = &session.document().manifest()["tracks"][index];
        if let Some(id) = device {
            let Some(_card) = find_card(session, track, node, id) else {
                return false;
            };
            if open_native {
                #[cfg(any(
                    target_os = "macos",
                    all(
                        target_os = "windows",
                        any(target_arch = "x86_64", target_arch = "aarch64")
                    )
                ))]
                self.plugins.open_from_mixer(session, track, _card);
            }
        }
        self.cancel_dialogs();
        self.track_selection(Some((session.stamp().generation, track)));
        self.select_one(device);
        self.reveal = device;
        true
    }

    pub(crate) fn prune_compare(&mut self, session: &ProjectSession) {
        self.resolve_selection(session);
        self.compare.prune(session);
    }

    pub(crate) fn take_compare_edit(&mut self) -> Option<DeviceEditorEdit> {
        self.compare.take_edit().map(DeviceEditorEdit::Compare)
    }

    pub(crate) fn finish_edit(&mut self, edit: DeviceEditorEdit) {
        if let DeviceEditorEdit::Compare(edit) = edit {
            self.compare.commit(edit);
        }
    }

    pub(crate) fn poll_plugin(
        &mut self,
        ctx: &egui::Context,
        session: Option<&ProjectSession>,
    ) -> Option<DeviceEditorEdit> {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        return self.plugins.poll(ctx, session);
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        {
            let _ = (ctx, session);
            None
        }
    }

    pub(crate) fn stage_device_draft(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        slot: usize,
        source: &str,
        request: &str,
        origin: crate::scripting::DraftOrigin,
    ) -> Result<(), String> {
        self.custom
            .stage_proposal(session, track, slot, source, request, origin)
    }

    pub(crate) fn clear_stale_device_draft(&mut self, stamp: Option<ndms_session::Stamp>) {
        self.custom.clear_stale_proposal(stamp);
    }

    pub(crate) fn revoke_mcp_device_draft(&mut self) {
        self.custom.revoke_mcp_draft();
    }

    pub(crate) fn poll_custom_action(&mut self) -> Option<crate::custom_devices::Action> {
        self.racks
            .pending_custom
            .take()
            .or_else(|| {
                self.modular_racks
                    .values_mut()
                    .chain(self.windows.surfaces().map(|surface| &mut surface.racks))
                    .find_map(|rack| rack.pending_custom.take())
            })
            .or_else(|| self.custom.take_action())
    }

    pub(crate) fn receive_custom_notice(
        &mut self,
        result: Result<Option<crate::custom_devices::Notice>, String>,
    ) {
        self.custom.receive(result);
    }

    pub(crate) fn finish_custom_replacement(
        &mut self,
        result: Result<crate::custom_devices::Notice, String>,
    ) {
        self.custom.finish_replacement(result);
    }

    pub(crate) fn confirm_hosted_processing(&mut self, approval: &HostedApproval) {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.plugins.confirm_processing(approval);
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        let _ = approval;
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn sync_hosted_loading(
        &mut self,
        ctx: &egui::Context,
        session: Option<&ProjectSession>,
        playback: &mut crate::playback::Playback,
    ) {
        let action = self.plugins.playback_load_action.take();
        self.plugins.playback_loads = session.map_or_else(Default::default, |session| {
            if let Some((stamp, track, device, action)) = action {
                playback.hosted_load_action(ctx, session, stamp, track, device, action);
            }
            playback.hosted_load_status(session)
        });
        self.plugins.playback_facts = session.map_or_else(Default::default, |session| {
            playback.track_hosted_facts(session)
        });
        self.plugins.allowed.clear();
        if let Some(session) = session {
            self.plugins
                .allowed
                .extend(playback.track_hosted_approvals(session));
        }
        self.plugins.rack_approved = session.map_or_else(Default::default, |session| {
            playback.rack_hosted_approvals(session)
        });
        self.plugins.rack_parameters = session.map_or_else(Default::default, |session| {
            playback.rack_hosted_parameters(session)
        });
        self.cv_ports = session.map_or_else(Default::default, |session| {
            playback.instrument_cv_ports(session)
        });
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn take_rack_hosted_request(
        &mut self,
        enabled: bool,
    ) -> Option<(RackHostedRequest, Option<ndms_plugins::ApprovedBinary>)> {
        if self.plugins.rack_request.as_ref()?.0.enabled != enabled {
            return None;
        }
        self.plugins.rack_request.take()
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn revoke_rack_plugin_editor(&mut self, device: DeviceId) {
        self.plugins.revoke_rack_editor(device);
    }

    pub(crate) fn poll_runtime_approval(&mut self) -> Option<(HostedApproval, HostedProcessing)> {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        return self.plugins.take_approval();
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        None
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn take_binary_selection_request(
        &mut self,
    ) -> Option<(BinarySelection, Option<std::path::PathBuf>)> {
        self.plugins.take_binary_selection_request()
    }

    pub(crate) fn open_inserted_plugin(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        device: DeviceId,
        plugin: ndms_plugins::PluginId,
    ) -> bool {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        return self.plugins.open_inserted(session, track, device, plugin);
        #[allow(unreachable_code)]
        false
    }

    pub(crate) fn can_review_discovered_plugins(&self) -> bool {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        return self.plugins.can_review_discovered_plugins();
        #[allow(unreachable_code)]
        false
    }

    pub(crate) fn select_discovered_plugin(
        &mut self,
        session: &ProjectSession,
        format: ndms_plugins::BinaryFormat,
        path: std::path::PathBuf,
    ) {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.plugins.select_discovered_plugin(session, format, path);
    }

    /// Asks for the approval of an Audio Unit that macOS lists.
    pub(crate) fn select_registered_unit(
        &mut self,
        session: &ProjectSession,
        unit: ndms_plugins::RegisteredUnit,
    ) {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.plugins.select_registered_unit(session, unit);
    }

    pub(crate) fn review_discovered_plugins(
        &mut self,
        ui: &mut egui::Ui,
        lang: crate::settings::Language,
        roots: impl FnOnce() -> crate::settings::plugin_scan::Roots,
        log_dir: Option<std::path::PathBuf>,
    ) -> Option<crate::settings::plugin_scan::Roots> {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        return self
            .plugins
            .review_discovered_plugins(ui, lang, roots, log_dir);
        #[allow(unreachable_code)]
        None
    }

    pub(crate) fn cancel_plugin_inventory(&mut self) {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.plugins.cancel_plugin_inventory();
    }

    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn set_binary_candidate(
        &mut self,
        request: BinarySelection,
        candidate: Result<ndms_plugins::StagedBinary, String>,
        session: Option<&ProjectSession>,
    ) {
        self.plugins
            .set_binary_candidate(request, candidate, session);
    }

    pub(crate) fn refresh(&mut self, session: &ProjectSession, track: Option<TrackId>) {
        self.resolve_selection(session);
        self.refresh_device(session, track, self.selected);
    }

    fn refresh_device(
        &mut self,
        session: &ProjectSession,
        track: Option<TrackId>,
        selected: Option<DeviceId>,
    ) {
        let stamp = session.stamp();
        let node = track
            .and_then(|track| device_owner(session, track))
            .map(|(node, _)| node);
        if !self
            .instrument_values
            .as_ref()
            .is_some_and(|cached| cached.stamp == stamp && cached.track == track)
        {
            let values = node
                .map(|track| &track["instrument"])
                .filter(|instrument| {
                    builtin_kind(DeviceKind::Instrument, instrument).is_some_and(|kind| {
                        (kind != 1 || !instrument["state"].is_null())
                            && registered_slug(DeviceKind::Instrument, kind).is_some()
                    })
                })
                .map(|instrument| {
                    if instrument["kind"].as_i64() == Some(1) {
                        session
                            .sampler_editor_program(track.expect("selected instrument has a track"))
                            .map(|(_, values)| values)
                            .map_err(|error| error.to_string())
                    } else {
                        ndms_instruments::read_parameter_values(session.document(), instrument)
                            .map_err(|error| error.to_string())
                    }
                });
            self.instrument_values = Some(InstrumentValues {
                stamp,
                track,
                values,
            });
        }

        let selected = track
            .zip(node)
            .zip(selected)
            .and_then(|((track, node), id)| find_card(session, track, node, id));
        self.racks.refresh(session.document(), stamp, selected);
        if let Some(card) =
            selected.filter(|card| card.stage == DeviceKind::Audio && rack_kind(*card).is_none())
            && !self
                .automation_support
                .as_ref()
                .is_some_and(|cached| cached.stamp == stamp && cached.device == card.id)
        {
            self.automation_support = Some(AutomationSupport {
                stamp,
                device: card.id,
                parameters: parameters::automation_support(session.document(), card),
            });
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        commands: &mut Vec<Command>,
    ) {
        self.show_chain(
            ui,
            session,
            selected_track,
            Language::default(),
            commands,
            None,
        );
    }

    fn choose_instrument(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        index: usize,
    ) -> Option<Command> {
        let stamp = session.stamp();
        if !self
            .instrument_menu
            .is_some_and(|(cached, owner, _)| cached == stamp && owner == track)
        {
            self.instrument_menu = Some((stamp, track, instrument_menu(session, track, index)));
        }
        let (_, _, menu) = self.instrument_menu?;
        let menu = menu?;
        let (label, current, custom) = match menu {
            InstrumentMenu::Insert => ("Choose instrument", None, true),
            InstrumentMenu::Choose { custom } => ("Choose instrument", Some(0), custom),
            InstrumentMenu::Replace { current } => ("Replace instrument", Some(current), false),
            InstrumentMenu::Swap => ("Replace instrument", None, false),
        };
        let source = instrument_picker(
            ui,
            label,
            [(EXTERNAL_MIDI_KIND, "external-midi")]
                .into_iter()
                .chain(available_devices(DeviceKind::Instrument))
                .filter(|(kind, _)| {
                    !matches!(menu, InstrumentMenu::Replace { current } if *kind == current)
                        && (*kind != 20 || custom)
                }),
            || self.instrument_plugins(stamp.generation),
        )?;
        let kind = match source {
            device_drop::Source::Builtin(_, kind)
                if kind != device_drop::RHYTHM && !matches!(menu, InstrumentMenu::Swap) =>
            {
                kind
            }
            // Rhythm waits for its default kit. A plug-in or Custom instrument on either side
            // needs the browser's checks for the approved catalog and for lost routing.
            source => {
                source.queue(
                    ui.ctx(),
                    stamp,
                    device_drop::Target::Track {
                        track,
                        scene: 0,
                        placement: device_drop::Placement::ReplaceInstrument { ask: true },
                    },
                );
                return None;
            }
        };
        if current == Some(kind) {
            return None;
        }
        Some(if current.is_some() && kind != 20 {
            Command::ReplaceBuiltinInstrument {
                track,
                kind: kind as u32,
            }
        } else {
            Command::InsertDevice {
                track,
                kind: DeviceKind::Instrument,
                builtin_kind: kind,
                index: 0,
            }
        })
    }

    /// Enabled plug-in instruments by name, as `DeviceChainView.PluginInstruments` in Nota DAW.
    fn instrument_plugins(&self, generation: u64) -> Vec<(String, ndms_plugins::PluginDescriptor)> {
        use crate::settings::plugin_visibility::{Format, plugin_stage};
        let mut plugins: Vec<_> = self
            .browser_plugin_catalog(generation)
            .into_iter()
            .filter(|plugin| {
                plugin_stage(plugin) == Some(DeviceKind::Instrument)
                    && self.rack_plugin_visibility.enabled(plugin.id)
            })
            .map(|plugin| {
                let format = Format::of(plugin.id).label();
                (format!("{} ({format})", plugin.name), plugin)
            })
            .collect();
        plugins.sort_by_cached_key(|(label, _)| label.to_lowercase());
        plugins
    }

    pub(crate) const XL_DOCK_HEIGHT: f32 = xl::DOCK_HEIGHT;

    pub(crate) fn has_docked_xl(&self, session: &ProjectSession, track: Option<TrackId>) -> bool {
        track.is_some_and(|track| {
            device_owner(session, track).is_some_and(|(node, _)| {
                xl::active(session, track, node)
                    .is_some_and(|card| !self.windows.hold(track, card.id))
            })
        })
    }

    fn show_chain(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        language: Language,
        commands: &mut Vec<Command>,
        dock: Option<window::DockControls>,
    ) {
        self.aurora
            .retain(session.stamp(), selected_track, self.selected);
        if ui.is_enabled() {
            let available = |device| {
                session
                    .song_midi_device(device)
                    .is_some_and(|(_, stage, kind)| {
                        stage == DeviceKind::Instrument && kind == aurora::KIND
                    })
            };
            self.aurora.finish_imports(available, commands);
            if !commands.is_empty() {
                ui.ctx().request_repaint();
            }
        }
        let Some((track, (node, name))) =
            selected_track.and_then(|track| Some((track, device_owner(session, track)?)))
        else {
            self.track_selection(None);
            self.racks.cancel_confirmation();
            self.cancel_instrument_transfer();
            ui.label(theme::secondary("Select a track to edit its devices."));
            return;
        };
        let tracks = array(&session.document().manifest()["tracks"]);
        // Nota shows the Master in the same view as a track (DeviceChainView.cs:112-117).
        let master = track == TrackId::MASTER;
        let drop_target = if master {
            device_drop::Target::Master
        } else {
            device_drop::Target::track(track)
        };
        self.track_selection(Some((session.stamp().generation, track)));

        let title = if master {
            "Master · Audio Effects".into()
        } else {
            name
        };
        ui.add(egui::Label::new(theme::strong(title, 15.0)).truncate());
        clipboard::show_notice(ui, session);
        ui.separator();
        ScrollArea::vertical()
            .id_salt(("device-chain", track))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let expanded = xl::active(session, track, node)
                    .filter(|card| !self.windows.hold(track, card.id));
                let expanded = expanded.map(|card| {
                    let chain = Chain {
                        session,
                        track,
                        tracks,
                        node,
                        len: stage_values(node, card.stage).len(),
                        language,
                    };
                    let height = (ui.clip_rect().height() - 145.0).clamp(300.0, 640.0);
                    let rect = ScrollArea::vertical()
                        .id_salt(("xl-panel", card.id))
                        .max_height(height)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            self.chain_card(ui, card, chain, commands, dock, xl::Placement::Panel);
                        })
                        .inner_rect;
                    ui.separator();
                    (card.id, rect)
                });
                for stage in [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio] {
                    if stage != DeviceKind::Audio && node["type"].as_u64() != Some(1) {
                        continue;
                    }
                    let values = stage_values(node, stage);
                    ui.push_id(stage_label(stage), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let stage_label = ui.add(
                                egui::Label::new(theme::strong(stage_label(stage), 13.0))
                                    .sense(egui::Sense::click()),
                            );
                            self.stage_clipboard(
                                ui,
                                &stage_label,
                                Chain {
                                    session,
                                    track,
                                    tracks,
                                    node,
                                    len: values.len(),
                                    language,
                                },
                                commands,
                            );
                            device_drop::drop_on(
                                ui,
                                stage_label.rect,
                                session,
                                drop_target,
                                Some(stage),
                                None,
                            );
                            let label = match stage {
                                DeviceKind::Instrument => {
                                    if let Some(index) = session.track_index(track) {
                                        commands.extend(
                                            self.choose_instrument(ui, session, track, index),
                                        );
                                    }
                                    return;
                                }
                                DeviceKind::Midi => "Add MIDI effect",
                                DeviceKind::Audio => "Add audio effect",
                            };
                            let choices = available_devices(stage)
                                .into_iter()
                                .filter(|(kind, _)| !master || *kind != 28);
                            if let Some(builtin_kind) = device_picker(ui, label, choices) {
                                commands.push(if master {
                                    Command::AppendMasterBuiltinEffect {
                                        kind: builtin_kind,
                                        preset: None,
                                    }
                                } else {
                                    Command::InsertDevice {
                                        track,
                                        kind: stage,
                                        builtin_kind,
                                        index: values.len(),
                                    }
                                });
                            }
                        });

                        #[cfg(any(
                            target_os = "macos",
                            all(
                                any(windows, target_os = "linux"),
                                any(target_arch = "x86_64", target_arch = "aarch64")
                            )
                        ))]
                        if stage == DeviceKind::Audio && !master {
                            self.plugins.catalog(
                                ui,
                                session,
                                track,
                                values.len(),
                                &self.rack_plugin_visibility,
                                commands,
                            );
                        }

                        if values.is_empty() {
                            let row = ui.label(theme::secondary(match stage {
                                DeviceKind::Midi => "MIDI passes through.",
                                DeviceKind::Instrument => "No instrument.",
                                DeviceKind::Audio => "Audio passes through.",
                            }));
                            let mut rect = row.rect;
                            rect.max.x = ui.clip_rect().right();
                            device_drop::drop_on(ui, rect, session, drop_target, Some(stage), None);
                        }

                        let spacing = ui.spacing().item_spacing.y;
                        for (slot, value) in values.iter().enumerate() {
                            if let Some(id) = session.device_id(track, stage, slot) {
                                let card = Card {
                                    id,
                                    stage,
                                    slot,
                                    value,
                                };
                                let chain = Chain {
                                    session,
                                    track,
                                    tracks,
                                    node,
                                    len: values.len(),
                                    language,
                                };
                                let placement = match expanded {
                                    _ if self.windows.hold(track, id) => xl::Placement::Window,
                                    Some((owner, rect)) if owner == id => {
                                        xl::Placement::Placeholder(rect)
                                    }
                                    _ => xl::Placement::Inline,
                                };
                                let rect =
                                    self.chain_card(ui, card, chain, commands, dock, placement);
                                if stage == DeviceKind::Instrument {
                                    device_drop::drop_on(
                                        ui,
                                        rect,
                                        session,
                                        drop_target,
                                        Some(stage),
                                        None,
                                    );
                                } else {
                                    let rect = rect.expand2(egui::vec2(0.0, 0.5 * spacing));
                                    device_drop::card_drop(ui, rect, session, track, stage, slot);
                                }
                            }
                        }
                    });
                    ui.add_space(5.0);
                }
                let add = ui
                    .add(Button::new("+").min_size(egui::vec2(28.0, 22.0)))
                    .on_hover_text(loc("Add an audio effect: search the browser"));
                add.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        ui.is_enabled(),
                        loc("Add an audio effect"),
                    )
                });
                self.find_effect |= add.clicked();
                let height = ui.clip_rect().bottom() - ui.cursor().top();
                if height > 0.0
                    && ui
                        .allocate_response(
                            egui::vec2(ui.available_width(), height),
                            egui::Sense::click(),
                        )
                        .clicked()
                {
                    self.select_one(None);
                }
            });
        self.aurora
            .retain(session.stamp(), selected_track, self.selected);
        if ui.is_enabled() {
            self.racks
                .show_confirmation(ui.ctx(), session, track, commands);
            self.show_instrument_transfer(ui.ctx(), session, track, commands);
        } else {
            self.cancel_instrument_transfer();
        }
    }

    /// The voices that sound now, at the end of a docked card's title: DeviceChainView.Shell.cs
    /// 226-236. The instruments left out count theirs on the card itself.
    fn voice_count(&self, ui: &Ui, card: Card<'_>, chain: Chain<'_>, title: &egui::Response) {
        let Some(kind) = kind(card).filter(|kind| {
            let counted = [sampler::KIND, volt::KIND, bass::KIND, aurora::KIND].contains(kind);
            counted && card.stage == DeviceKind::Instrument && !is_plugin(card)
        }) else {
            return;
        };
        let meters = self.device_meters.as_ref();
        let Some(active) = meters.and_then(|m| m.active_voices(chain.session, chain.track)) else {
            return;
        };
        let mono = || {
            let cached = self.instrument_values.as_ref()?;
            let values = cached.values.as_ref()?.as_ref().ok()?;
            let registration = ndms_instruments::REGISTRATIONS
                .iter()
                .find(|entry| entry.kind == kind)?;
            let index = registration
                .parameters
                .iter()
                .position(|p| p.id == "mono")?;
            Some(*values.get(index)? > 0.5)
        };
        let text = if kind == sampler::KIND {
            active.to_string()
        } else if mono() == Some(true) {
            "mono".into()
        } else {
            format!("{active}/16")
        };
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
        // A narrow title is all name.
        if title.rect.width() >= 240.0 {
            let ink = theme::color(theme::MUTED);
            let count = ui.painter().layout_no_wrap(text, theme::numeric(10.0), ink);
            let inset = egui::vec2(count.size().x + 8.0, count.size().y / 2.0);
            ui.painter()
                .galley(title.rect.right_center() - inset, count, ink);
        }
    }

    fn card(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
        dock: Option<window::DockControls>,
    ) -> egui::Rect {
        self.chain_card(ui, card, chain, commands, dock, xl::Placement::Inline)
    }

    fn chain_card(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
        dock: Option<window::DockControls>,
        placement: xl::Placement,
    ) -> egui::Rect {
        // A window has the ID of the card that it replaces, so that open chains stay open.
        let id = match placement {
            xl::Placement::Panel => "device-card-xl",
            xl::Placement::Window => "device-card-elsewhere",
            _ => "device-card",
        };
        let rect = ui
            .scope_builder(
                egui::UiBuilder::new().id((id, chain.session.stamp().generation, card.id)),
                |ui| {
                    let _text = theme::device_card_text(ui);
                    self.card_contents(ui, card, chain, commands, dock, placement);
                },
            )
            .response
            .rect;
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        crate::midi_monitor::marks::card(ui, rect, card.id);
        rect
    }

    fn card_contents(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
        dock: Option<window::DockControls>,
        placement: xl::Placement,
    ) {
        let expanded = matches!(placement, xl::Placement::Panel);
        let dock = dock.map(|dock| dock.for_card(card, chain));
        let name = card_name(card);
        let in_window = self.windows.drawing;
        let elsewhere = matches!(placement, xl::Placement::Window);
        let instrument = self
            .instrument_values
            .as_ref()
            .filter(|cached| {
                cached.stamp == chain.session.stamp() && cached.track == Some(chain.track)
            })
            .and_then(|cached| cached.values.as_ref());
        let instrument_view = |builtin| {
            if card.stage != DeviceKind::Instrument || kind(card) != Some(builtin) {
                return None;
            }
            window::controls::instrument_view(builtin, instrument?.as_deref().ok())
        };
        let volt_view = instrument_view(volt::KIND);
        // The size of the editor is not chosen in a window, nor on the card that stands for it.
        let sized = !in_window && !elsewhere;
        let keys_view = instrument_view(keys::KIND).filter(|_| sized);
        let effect_view = sized.then(|| effect_panel::compact_view(card)).flatten();
        let xl_view = (!in_window).then(|| xl::view(card)).flatten();
        let open = self.selected == Some(card.id) || in_window || expanded;
        let highlighted = in_window || self.is_selected(card.id);
        let folded = !in_window && card.value["folded"].as_bool().unwrap_or(false);
        let border = if highlighted {
            ui.visuals().selection.stroke.color
        } else {
            // NotaThemeService.cs:290
            theme::role("Seam")
        };
        // DeviceChainView.Fold.cs:81, DeviceChainView.Shell.cs:518-520: picking only adds the ring.
        let fill = if folded {
            theme::role("DeviceHeader")
        } else {
            theme::role_color("SurfaceCard", theme::color(PANEL))
        };
        theme::panel(PANEL, 8, 6)
            .fill(fill)
            .corner_radius(theme::radius(theme::RadiusStep::Card, 4))
            .stroke(egui::Stroke::new(1.0, border))
            .show(ui, |ui| {
                let width = if expanded {
                    ui.available_width()
                } else if elsewhere || matches!(placement, xl::Placement::Placeholder(_)) {
                    ui.available_width().min(260.0)
                } else if card.stage == DeviceKind::Audio
                    && kind(card) == Some(19)
                    && !is_plugin(card)
                {
                    ui.available_width()
                        .min(effect_panel::shutter::preferred_width(card.value))
                } else if matches!(keys_view, Some((_, true))) {
                    ui.available_width().min(260.0)
                } else if let Some((_, small)) = effect_view {
                    ui.available_width().min(if small { 260.0 } else { 700.0 })
                } else {
                    ui.available_width()
                };
                // The expanded editor has a key that closes it instead.
                let removable = !in_window && !expanded;
                ui.set_width(if removable { width - REMOVE_KEY } else { width });
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.spacing_mut().interact_size.y = 22.0;

                let title = |ui: &mut Ui, width| {
                    ui.add(
                        Button::new(theme::strong(&name, 13.0))
                            .selected(highlighted)
                            .sense(if !in_window && !expanded {
                                egui::Sense::click_and_drag()
                            } else {
                                egui::Sense::click()
                            })
                            .truncate()
                            .min_size(egui::vec2(width, 22.0)),
                    )
                    .on_hover_text(&name)
                };
                let mut new_size = None;
                let title = if folded {
                    ui.horizontal(|ui| {
                        self.bypass_checkbox(ui, card, chain, &name, commands);
                        title(ui, ui.available_width())
                    })
                    .inner
                } else if let Some((index, mut size)) = xl_view.filter(|_| sized) {
                    if size == xl::Size::Xl && matches!(placement, xl::Placement::Inline) {
                        size = xl::Size::Large;
                    }
                    ui.horizontal_wrapped(|ui| {
                        let width = ui.available_width();
                        let title = title(ui, if width >= 145.0 { width - 92.0 } else { width });
                        new_size = xl::choose(ui, chain.language, size).map(|size| (index, size));
                        title
                    })
                    .inner
                } else if let Some((index, small)) =
                    effect_view.or(keys_view).or(volt_view.filter(|_| sized))
                {
                    ui.horizontal(|ui| {
                        let buttons = window::controls::size_width(ui);
                        let title = title(ui, (ui.available_width() - buttons).max(0.0));
                        if let Some(next) = window::controls::size(ui, chain.language, small) {
                            commands.push(Command::SetDeviceParameter {
                                device: card.id,
                                index,
                                value: f64::from(next),
                            });
                        }
                        title
                    })
                    .inner
                } else {
                    title(ui, ui.available_width())
                };
                if !in_window && !folded {
                    self.voice_count(ui, card, chain, &title);
                }

                if removable {
                    ui.set_width(width);
                    if remove_key(ui, title.rect, &name) {
                        self.remove_cards(chain, &[card], commands);
                    }
                }

                if let Some(anchor) = crate::connections::assistant_manual::current_anchor(ui.ctx())
                    && let Some((stage, id)) =
                        crate::workspace_ui::documentation::manual_device(anchor)
                    && stage == card.stage
                    && kind(card) == Some(id)
                    && !is_plugin(card)
                {
                    crate::connections::assistant_manual::outline(ui, &title, anchor);
                }
                if self.reveal == Some(card.id)
                    && !in_window
                    && !matches!(placement, xl::Placement::Placeholder(_))
                {
                    title.scroll_to_me(Some(egui::Align::Center));
                    self.reveal = None;
                }
                if let Some((index, size)) = new_size {
                    xl::set_size(card, chain, index, size, commands);
                    if size == xl::Size::Xl || expanded {
                        self.select_one(Some(card.id));
                        self.reveal = Some(card.id);
                    }
                }
                let can_compare = !is_plugin(card)
                    && !external_midi(card)
                    && crate::custom_devices::kind(card.stage, card.value).is_none()
                    && rack_kind(card).is_none()
                    && unsupported(card).is_none();

                let details = |editor: &mut Self, ui: &mut Ui| {
                    if ui.button(documentation::label(chain.language)).clicked() {
                        let builtin = (!is_plugin(card)).then(|| kind(card)).flatten();
                        documentation::Page::Device(card.stage, builtin).open(ui.ctx());
                        ui.close();
                    }
                    editor.controller_pages_item(ui, chain.session, card, chain.language);
                    if can_compare {
                        let instrument = editor
                            .instrument_values
                            .as_ref()
                            .filter(|cached| {
                                cached.stamp == chain.session.stamp()
                                    && cached.track == Some(chain.track)
                            })
                            .and_then(|cached| cached.values.as_ref());
                        editor
                            .compare
                            .menu(ui, card, chain.session.stamp(), instrument);
                    }
                };
                if in_window {
                    title.context_menu(|ui| details(self, ui));
                } else {
                    if title.secondary_clicked() && !self.is_selected(card.id) {
                        self.select_one(Some(card.id));
                    }
                    if title.clicked() {
                        title.request_focus();
                        let modifiers = ui.input(|input| input.modifiers);
                        if title.double_clicked()
                            && !expanded
                            && self.last_header_click == Some(card.id)
                            && modifiers.is_none()
                        {
                            commands.push(Command::SetDeviceFolded {
                                device: card.id,
                                folded: !folded,
                            });
                            self.last_header_click = None;
                        } else {
                            self.last_header_click = Some(card.id);
                            self.select_card(card.id, chain, modifiers);
                        }
                        ui.ctx().request_repaint();
                    }
                    keep_palette_focus(ui, &title);
                    if !expanded {
                        self.header_drag(ui, &title, card, chain, commands);
                    }
                    if expanded
                        && title.enabled()
                        && title.has_focus()
                        && !egui::Popup::is_any_open(ui.ctx())
                        && ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                        })
                        && let Some((index, _)) = xl_view
                    {
                        xl::set_size(card, chain, index, xl::Size::Large, commands);
                        self.reveal = Some(card.id);
                    }
                    self.header_keys(ui, &title, chain, commands);
                    title.context_menu(|ui| {
                        self.selection_menu(ui, card, chain, commands, |editor, ui| {
                            if folded {
                                editor.controller_pages_item(
                                    ui,
                                    chain.session,
                                    card,
                                    chain.language,
                                );
                            } else {
                                details(editor, ui);
                            }
                            ui.separator();
                        });
                    });
                }
                if folded {
                    return;
                }
                ui.push_id("pop-out-control", |ui| {
                    if let Some(dock) = dock
                        && self.pop_out_control(ui, card, chain, dock)
                        && !matches!(placement, xl::Placement::Inline)
                        && let Some((index, _)) = xl_view
                    {
                        xl::set_size(card, chain, index, xl::Size::Large, commands);
                    }
                });
                if !in_window {
                    self.bypass_checkbox(ui, card, chain, &name, commands);
                }
                if let xl::Placement::Placeholder(rect) = placement {
                    if ui
                        .button(window::controls::localized(
                            chain.language,
                            "Show XL editor above",
                            "上の特大エディターを表示",
                        ))
                        .clicked()
                        || title.clicked()
                    {
                        self.select_one(Some(card.id));
                        ui.scroll_to_rect(rect, Some(egui::Align::Min));
                    }
                    return;
                }
                if elsewhere
                    && ui
                        .button(chain.language.text("Open in its own window"))
                        .on_hover_text(chain.language.text(
                            "The editor is open in its own window. Click to bring it forward; \
                             close the window to bring the editor back to the card.",
                        ))
                        .clicked()
                {
                    self.show_device_window_again(ui.ctx(), card, chain);
                }
                if !open {
                    return;
                }

                if expanded {
                    if let Some((index, _)) = xl_view
                        && ui
                            .small_button(window::controls::localized(
                                chain.language,
                                "Close XL",
                                "特大表示を閉じる",
                            ))
                            .clicked()
                    {
                        xl::set_size(card, chain, index, xl::Size::Large, commands);
                        self.reveal = Some(card.id);
                    }
                    xl::presets(ui, card, chain, commands);
                } else {
                    ui.horizontal_wrapped(|ui| {
                        if card.stage == DeviceKind::Instrument {
                            for (label, copy) in
                                [("Move to track…", false), ("Copy to track…", true)]
                            {
                                if ui.button(label).clicked() {
                                    self.begin_instrument_transfer(card, chain, copy);
                                }
                            }
                        } else {
                            for (label, slot) in [
                                ("Move up", card.slot.checked_sub(1)),
                                (
                                    "Move down",
                                    (card.slot + 1 < chain.len).then_some(card.slot + 1),
                                ),
                            ] {
                                if ui.add_enabled(slot.is_some(), Button::new(label)).clicked()
                                    && let Some(index) = slot
                                {
                                    commands.push(chain.move_card(card.id, index));
                                }
                            }
                        }
                        if ui.button(loc("Remove")).clicked() {
                            self.remove_cards(chain, &[card], commands);
                        }
                    });
                }
                if elsewhere {
                    return;
                }
                self.master_gain_match(ui, card, chain);
                self.card_body(
                    ui,
                    card,
                    chain,
                    commands,
                    CardLayout {
                        dock,
                        in_window,
                        volt_view,
                        modular_small: None,
                        xl: expanded,
                    },
                );
            });
    }
    pub(crate) fn refresh_modular(&mut self, session: &ProjectSession, track: TrackId) {
        let stamp = session.stamp();
        if self.modular_track != Some((stamp, track)) {
            if self
                .modular_track
                .is_some_and(|(old, owner)| old.generation == stamp.generation && owner == track)
            {
                self.modular_racks
                    .retain(|id, _| session.device_order().any(|device| device == *id));
            } else {
                self.modular_racks.clear();
            }
            self.modular_track = Some((stamp, track));
        }
        self.refresh(session, Some(track));
    }

    pub(crate) fn modular_card(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        (track, id, stage, slot): (TrackId, DeviceId, DeviceKind, usize),
        language: Language,
        (size, remove, capture_cv): (ModularCardSize, bool, bool),
        commands: &mut Vec<Command>,
    ) -> Option<(usize, egui::Rect)> {
        let tracks = array(&session.document().manifest()["tracks"]);
        let node = session
            .track_index(track)
            .and_then(|index| tracks.get(index))?;
        let values = stage_values(node, stage);
        let value = values
            .get(slot)
            .filter(|_| session.device_id(track, stage, slot) == Some(id))?;
        let card = Card {
            id,
            stage,
            slot,
            value,
        };
        let chain = Chain {
            session,
            track,
            tracks,
            node,
            len: values.len(),
            language,
        };
        let rack = rack_kind(card).is_some();
        if rack {
            std::mem::swap(&mut self.racks, self.modular_racks.entry(id).or_default());
            self.racks
                .refresh(session.document(), session.stamp(), Some(card));
        }
        if remove {
            self.remove_cards(chain, &[card], commands);
        }
        let mut draw = |ui: &mut Ui| {
            let _text = theme::device_card_text(ui);
            self.modular_body(ui, card, chain, size, commands);
        };
        let cv_control = if capture_cv
            && ui.is_enabled()
            && !rack
            && !is_plugin(card)
            && crate::custom_devices::kind(stage, value).is_none()
        {
            parameters::capture_cv_control(ui, draw)
        } else {
            draw(ui);
            None
        };
        if rack {
            if ui.is_enabled() {
                self.racks
                    .show_confirmation(ui.ctx(), session, track, commands);
            }
            std::mem::swap(
                &mut self.racks,
                self.modular_racks.get_mut(&id).expect("rack exists"),
            );
        }
        cv_control
    }

    fn modular_body(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        size: ModularCardSize,
        commands: &mut Vec<Command>,
    ) {
        let Card {
            id, stage, value, ..
        } = card;
        let Chain { session, track, .. } = chain;
        if size == ModularCardSize::Xs && !is_plugin(card) {
            ui.collapsing(loc("Parameters"), |ui| {
                let instrument = self
                    .instrument_values
                    .as_ref()
                    .filter(|cached| cached.stamp == session.stamp() && cached.track == Some(track))
                    .and_then(|cached| cached.values.as_ref());
                match parameters(stage, value, instrument) {
                    Ok(params) if !params.is_empty() => {
                        let audition =
                            (stage == DeviceKind::Audio).then(|| Audition::insert(session, id));
                        let owner = Some((card, chain, &[][..]));
                        parameter_groups(ui, &params, owner, audition, |index, value| {
                            commands.push(Command::SetDeviceParameter {
                                device: id,
                                index,
                                value,
                            });
                        })
                    }
                    Ok(_) => {
                        ui.label(theme::secondary("No built-in parameters"));
                    }
                    Err(error) => {
                        ui.label(error);
                    }
                }
            });
            return;
        }
        let small = size != ModularCardSize::Large;
        let volt_view = (stage == DeviceKind::Instrument && kind(card) == Some(volt::KIND))
            .then(|| {
                window::controls::instrument_view(
                    volt::KIND,
                    self.instrument_values
                        .as_ref()?
                        .values
                        .as_ref()?
                        .as_ref()
                        .ok()
                        .map(Vec::as_slice),
                )
            })
            .flatten()
            .map(|(index, _)| (index, small));
        self.card_body(
            ui,
            card,
            chain,
            commands,
            CardLayout {
                dock: None,
                in_window: false,
                volt_view,
                modular_small: Some(small),
                xl: false,
            },
        );
    }

    fn card_body(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
        CardLayout {
            dock,
            in_window,
            volt_view,
            modular_small,
            xl,
        }: CardLayout,
    ) {
        if self.master_body(ui, card, chain) {
            return;
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if plugins::supported(card) {
            self.plugins.show(
                ui,
                chain.session,
                chain.track,
                card,
                modular_small,
                commands,
            );
            return;
        }
        if let Some(kind) = crate::custom_devices::kind(card.stage, card.value) {
            self.custom.show(
                ui,
                chain.session,
                crate::custom_devices::Device {
                    track: chain.track,
                    id: card.id,
                    stage: card.stage,
                },
                kind,
                card.value["state"].is_string(),
                commands,
            );
            return;
        }
        if let Some(rack_kind) = rack_kind(card) {
            let plugins = if rack_kind == ndms_racks::RackKind::Midi {
                Vec::new()
            } else {
                self.browser_plugin_catalog(chain.session.stamp().generation)
            };
            let place = self.racks.place;
            let open = self.racks.show(
                ui,
                chain,
                card,
                commands,
                racks::RackSurface {
                    dock,
                    meters: self.device_meters.as_ref(),
                    drum_audition: !in_window,
                    plugins: &plugins,
                    plugin_visibility: &self.rack_plugin_visibility,
                    #[cfg(any(
                        target_os = "macos",
                        all(
                            any(windows, target_os = "linux"),
                            any(target_arch = "x86_64", target_arch = "aarch64")
                        )
                    ))]
                    hosted: Some(&mut self.plugins),
                },
            );
            if in_window {
                self.racks.place = place;
            } else if self.racks.place != place {
                self.select_in_rack(card.id, self.racks.place);
            }
            if let Some(open) = open {
                self.open_child(ui.ctx(), card, chain, open);
            }
            return;
        }
        if external_midi(card) {
            self.external.show(ui, card, chain, commands);
            return;
        }
        if let Some(reason) = unsupported(card) {
            ui.label(
                RichText::new(reason)
                    .color(theme::role("Warning"))
                    .size(12.0),
            );
            return;
        }
        if !in_window && card.stage == DeviceKind::Instrument && kind(card) == Some(mosaic::KIND) {
            let target = mosaic::Target::Track {
                track: chain.track,
                device: card.id,
            };
            ui.horizontal(|ui| {
                if mosaic::init_button(ui, chain.language) {
                    commands.push(target.command(ndms_session::MosaicEdit::ResetCard));
                }
                self.mosaic
                    .sounds(ui, chain.session, target, (chain.language, true), commands);
            });
        }
        let effect_size = if in_window && effect_panel::compact_view(card).is_some() {
            Some(false)
        } else {
            modular_small
        };
        let compact_effect = effect_panel::is_compact(card, effect_size);
        let eq8 = card.stage == DeviceKind::Audio
            && !is_plugin(card)
            && matches!(kind(card), Some(0 | 13));
        let expanded_eq = eq8 && (xl || in_window);
        if card.stage == DeviceKind::Audio
            && !compact_effect
            && !expanded_eq
            && kind(card).is_some_and(sidechain::card_picks_source)
        {
            sidechain::card(ui, chain.session, chain.track, card, commands);
        }
        if card.stage == DeviceKind::Instrument && kind(card) == Some(11) {
            let label = ui.label(theme::secondary("React source"));
            commands.extend(sidechain::instrument(
                ui,
                chain.session,
                chain.track,
                card.id,
                card.value,
                (label.id, "No source"),
            ));
        }

        let instrument = self
            .instrument_values
            .as_ref()
            .filter(|cached| {
                cached.stamp == chain.session.stamp() && cached.track == Some(chain.track)
            })
            .and_then(|cached| cached.values.as_ref());
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        if card.stage == DeviceKind::Instrument
            // Modular nodes keep their own header, without MIDI Learn, as in Nota.
            && modular_small.is_none()
            && let Some(0 | keys::KIND | mosaic::KIND) = kind(card)
            && chain.session.device_id(chain.track, card.stage, card.slot) == Some(card.id)
            && let Some(Ok(values)) = instrument
            && crate::midi_monitor::card_learn::header(
                ui,
                chain.session.document(),
                chain.track,
                (card.id, card.stage, card.value),
                parameters::compact_view(card.value, values),
            )
        {
            return;
        }
        match parameters(card.stage, card.value, instrument) {
            Ok(mut params) if !params.is_empty() => {
                ui.separator();
                if card.stage == DeviceKind::Instrument
                    && let Some(kind) = kind(card)
                {
                    self.follow_lanes(ui, chain, kind, &mut params);
                }
                if card.stage == DeviceKind::Audio {
                    let live = self
                        .device_meters
                        .as_ref()
                        .and_then(|meters| meters.effect(chain.session, chain.track, card.slot));
                    if kind(card) == Some(12)
                        && let Some((rate, _)) = live
                        && let Some(control) = params.iter_mut().find(|p| p.index == 1)
                    {
                        control.set_crush_rate(rate);
                    }
                    let view = if expanded_eq {
                        let height = (ui.clip_rect().height() - 205.).clamp(174., 580.);
                        Some(effect_panel::View::Xl(height))
                    } else if eq8 {
                        Some(effect_panel::View::Compact(compact_effect))
                    } else if xl {
                        let height = (ui.clip_rect().height() - 200.0).clamp(120.0, 330.0);
                        Some(effect_panel::View::Xl(height))
                    } else {
                        effect_size.map(effect_panel::View::Compact)
                    };
                    if let Some(request) =
                        effect_panel::show(ui, card, chain.session, &params, commands, live, view)
                    {
                        self.effect_request = Some(EffectTarget {
                            stamp: chain.session.stamp(),
                            track: chain.track,
                            device: card.id,
                            slot: card.slot,
                            request,
                        });
                    }
                }
                let instrument_kind = (card.stage == DeviceKind::Instrument)
                    .then(|| kind(card))
                    .flatten();
                if instrument_kind == Some(grain::KIND) {
                    if let Some(path) = self.grain.show(
                        ui,
                        card,
                        chain,
                        &params,
                        grain::Source::Track(self.device_meters.as_ref()),
                        commands,
                    ) {
                        self.effect_request = Some(EffectTarget {
                            stamp: chain.session.stamp(),
                            track: chain.track,
                            device: card.id,
                            slot: card.slot,
                            request: EffectRequest::LoadGrain(path),
                        });
                    }
                } else if instrument_kind == Some(pendulum::KIND) {
                    let (live, actions) =
                        self.device_meters.as_ref().map_or((None, None), |meters| {
                            meters.pendulum(chain.session, chain.track)
                        });
                    pendulum::show(ui, card, chain, &params, commands, live, actions);
                } else if card.stage == DeviceKind::Instrument {
                    let mut scope = [0.0; ndms_instruments::GRAIN_SCOPE_VALUES];
                    let mut audio = [0.0; filter_graph::SPECTRUM_SAMPLES];
                    let live = self.device_meters.as_ref().and_then(|meters| {
                        meters.read(chain.session, chain.track, &mut scope, &mut audio)
                    });
                    let observed = live.map_or(&[][..], |(scope, _, _)| scope);
                    let wheels = self
                        .device_meters
                        .as_ref()
                        .and_then(|meters| meters.wheels(chain.session, chain.track));
                    let voices = self
                        .device_meters
                        .as_ref()
                        .and_then(|meters| meters.active_voices(chain.session, chain.track))
                        .and_then(|active| patch::voices(instrument_kind?, &params, active));
                    if let Some(voices) = voices {
                        ui.label(theme::secondary(format!("Voices {voices}")));
                    }
                    // The wheel turns the instrument itself: some do not hear a MIDI one.
                    let track_wheel = Some(
                        self.device_meters
                            .as_ref()
                            .and_then(|meters| meters.pitch_wheel(chain.session, chain.track))
                            .map_or(
                                volt::wheel::Route::Track(chain.track, card.id),
                                volt::wheel::Route::Rack,
                            ),
                    );
                    match instrument_kind {
                        Some(0) => synth::show(ui, card, chain, &params, commands, live, true),
                        Some(1) => self.sampler.show(
                            ui,
                            card,
                            chain,
                            &params,
                            commands,
                            sampler::Target::Track {
                                live,
                                lfo: self.device_meters.as_ref().and_then(|meters| {
                                    meters.sampler_lfo(chain.session, chain.track)
                                }),
                                wheels,
                                actions: self.device_meters.as_ref().and_then(|meters| {
                                    meters.instrument_actions(chain.session, chain.track)
                                }),
                                playhead: self.playhead,
                            },
                        ),
                        Some(aurora::KIND) => {
                            self.aurora.show(
                                ui,
                                card,
                                chain,
                                &params,
                                commands,
                                aurora::Source::Track(live, wheels, track_wheel),
                            );
                        }
                        Some(volt::KIND) => {
                            let live = volt::Live {
                                scope: observed,
                                wheels,
                                spectrum: live.map(|(_, rate, audio)| (rate, audio)),
                                pitch_wheel: track_wheel,
                            };
                            volt::show(ui, card, chain, &params, commands, live, volt_view);
                        }
                        Some(bass::KIND) => {
                            let live = volt::Live {
                                scope: observed,
                                wheels,
                                spectrum: live.map(|(_, rate, audio)| (rate, audio)),
                                pitch_wheel: track_wheel,
                            };
                            bass::show(ui, card, chain, &params, commands, live);
                        }
                        Some(physical::KIND) => {
                            let rate = live.map_or(0., |(_, rate, _)| rate);
                            physical::show(ui, card, chain, &params, commands, (observed, rate));
                        }
                        Some(pentad::KIND) => pentad::show(
                            ui,
                            card,
                            chain,
                            &params,
                            commands,
                            volt::Live {
                                scope: observed,
                                wheels,
                                spectrum: live.map(|(_, rate, audio)| (rate, audio)),
                                pitch_wheel: track_wheel,
                            },
                        ),
                        Some(operator::KIND) => operator::show(
                            ui,
                            card,
                            chain,
                            &params,
                            commands,
                            operator::Live {
                                voices: self.device_meters.as_ref().and_then(|meters| {
                                    meters.active_voices(chain.session, chain.track)
                                }),
                                actions: self.device_meters.as_ref().and_then(|meters| {
                                    meters.instrument_actions(chain.session, chain.track)
                                }),
                                scope: observed,
                                spectrum: live.map(|(_, rate, audio)| (rate, audio)),
                                pitch_wheel: track_wheel,
                            },
                        ),
                        Some(rhythm::KIND) => {
                            let live = rhythm::Live {
                                waveform: &mut self.rhythm_waveform,
                                scope: observed,
                                actions: self.device_meters.as_ref().and_then(|meters| {
                                    meters.instrument_actions(chain.session, chain.track)
                                }),
                            };
                            let host = rhythm::Host::Track(dock);
                            if let Some(address) =
                                rhythm::show(ui, card, chain, &params, commands, live, host)
                            {
                                self.open_child(
                                    ui.ctx(),
                                    card,
                                    chain,
                                    window::ChildOpen {
                                        address,
                                        mode: window::PageMode::Gui,
                                    },
                                );
                            }
                        }
                        Some(consort::KIND) => consort::show(
                            ui,
                            card,
                            chain,
                            &params,
                            commands,
                            volt::Live {
                                scope: observed,
                                wheels,
                                spectrum: live.map(|(_, rate, audio)| (rate, audio)),
                                pitch_wheel: track_wheel,
                            },
                        ),
                        Some(flux::KIND) => flux::show(
                            ui,
                            card,
                            chain,
                            &params,
                            commands,
                            live.map(|(values, _, _)| values),
                            (true, self.playhead),
                        ),
                        Some(keys::KIND) => {
                            keys::show(ui, card, chain, &params, commands, observed)
                        }
                        Some(mosaic::KIND) => self.mosaic.show(
                            ui,
                            chain.session,
                            mosaic::Target::Track {
                                track: chain.track,
                                device: card.id,
                            },
                            &params,
                            commands,
                            mosaic::Live {
                                scope: observed,
                                loaded: self
                                    .device_meters
                                    .as_ref()
                                    .and_then(|m| m.instrument_reader(chain.session, chain.track))
                                    .and_then(|(index, reader)| reader.mosaic(index)),
                            },
                        ),
                        Some(18) => {
                            let reader = self
                                .device_meters
                                .as_ref()
                                .and_then(|m| m.instrument_reader(chain.session, chain.track));
                            twin::show(
                                ui,
                                card,
                                chain,
                                &params,
                                commands,
                                chain.track.into(),
                                twin::Live {
                                    scope: observed,
                                    input: reader.and_then(|(track, r)| r.twin_input(track)),
                                    actions: reader
                                        .and_then(|(track, r)| r.instrument_actions(track)),
                                    lfos: twin::lfos(|part, lfo| {
                                        reader?.1.lfo_playback(reader?.0, part, lfo)
                                    }),
                                },
                            )
                        }
                        _ => {}
                    }
                    if !matches!(
                        instrument_kind,
                        Some(
                            0 | 1
                                | physical::KIND
                                | aurora::KIND
                                | bass::KIND
                                | flux::KIND
                                | volt::KIND
                                | consort::KIND
                                | pentad::KIND
                                | operator::KIND
                        )
                    ) {
                        envelope::show(
                            ui,
                            card,
                            chain,
                            &params,
                            commands,
                            live.map_or(&[][..], |(values, _, _)| values),
                        );
                        let live = filter_graph::Live {
                            spectrum: live.map(|(_, rate, audio)| (rate, audio)),
                            scope: observed,
                        };
                        filter_graph::show(ui, card, chain, &params, commands, live);
                    }
                }
                if let Some(midi) = (card.stage == DeviceKind::Midi)
                    .then(|| kind(card).and_then(midi_kind))
                    .flatten()
                {
                    let live = self.device_meters.as_ref().and_then(|meters| {
                        meters.midi_effect(chain.session, chain.track, card.slot)
                    });
                    midi_panel::show(
                        ui,
                        card,
                        chain,
                        midi,
                        live,
                        (in_window, modular_small),
                        commands,
                    );
                }
                let automation_support = self.automation_support.as_ref().filter(|cached| {
                    cached.stamp == chain.session.stamp() && cached.device == card.id
                });
                if let Some(support) = automation_support {
                    match &support.parameters {
                        Ok(eligible) => self
                            .automation
                            .show(ui, card, chain, &params, eligible, commands),
                        Err(error) => {
                            ui.collapsing(crate::settings::loc("Automation"), |ui| {
                                ui.label(
                                    RichText::new(error)
                                        .color(theme::role("Warning"))
                                        .size(12.0),
                                );
                            });
                        }
                    }
                }
                let has_parameter_controls = card.stage == DeviceKind::Midi
                    || compact_effect
                    || eq8
                    || (card.stage == DeviceKind::Audio
                        && matches!(
                            kind(card),
                            Some(1..=3 | 6..=9 | 11 | 12 | 16 | 17 | 19..=27 | 29)
                        ))
                    || matches!(
                        instrument_kind,
                        Some(
                            0 | 1
                                | physical::KIND
                                | grain::KIND
                                | keys::KIND
                                | pendulum::KIND
                                | operator::KIND
                                | aurora::KIND
                                | bass::KIND
                                | flux::KIND
                                | volt::KIND
                                | consort::KIND
                                | pentad::KIND
                        )
                    );
                if !has_parameter_controls {
                    let automation = automation_support
                        .and_then(|support| support.parameters.as_ref().ok())
                        .map(|eligible| (card, chain, eligible.as_slice()))
                        .or(Some((card, chain, &[][..])));
                    let audition = (card.stage == DeviceKind::Audio)
                        .then(|| Audition::insert(chain.session, card.id));
                    parameter_groups(ui, &params, automation, audition, |index, value| {
                        commands.push(Command::SetDeviceParameter {
                            device: card.id,
                            index,
                            value,
                        });
                    });
                }
            }
            Ok(_) => {}
            Err(reason) => {
                ui.label(
                    RichText::new(reason)
                        .color(theme::role("Warning"))
                        .size(12.0),
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Chain<'a> {
    session: &'a ProjectSession,
    track: TrackId,
    tracks: &'a [Value],
    node: &'a Value,
    len: usize,
    language: Language,
}

fn find_card<'a>(
    session: &ProjectSession,
    track: TrackId,
    node: &'a Value,
    id: DeviceId,
) -> Option<Card<'a>> {
    [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio]
        .into_iter()
        .find_map(|stage| {
            stage_values(node, stage)
                .iter()
                .enumerate()
                .find(|(slot, _)| session.device_id(track, stage, *slot) == Some(id))
                .map(|(slot, value)| Card {
                    id,
                    stage,
                    slot,
                    value,
                })
        })
}

pub(crate) fn chain_rows<'a>(
    session: &'a ProjectSession,
    track: TrackId,
    node: &'a Value,
    stage: DeviceKind,
) -> impl Iterator<Item = (DeviceId, String, bool)> + 'a {
    stage_values(node, stage)
        .iter()
        .enumerate()
        .filter_map(move |(slot, value)| {
            let id = session.device_id(track, stage, slot)?;
            let name = card_name(Card {
                id,
                stage,
                slot,
                value,
            });
            let bypassed = value["bypassed"] == true;
            Some((id, name, bypassed))
        })
}

fn stage_label(stage: DeviceKind) -> &'static str {
    match stage {
        DeviceKind::Midi => "MIDI Effects",
        DeviceKind::Instrument => "Instrument",
        DeviceKind::Audio => "Audio Effects",
    }
}

pub(crate) fn stage_values(track: &Value, stage: DeviceKind) -> &[Value] {
    match stage {
        DeviceKind::Midi => array(&track["midiEffects"]),
        DeviceKind::Audio => array(&track["devices"]),
        DeviceKind::Instrument => {
            let instrument = &track["instrument"];
            if instrument.is_null() || instrument["kind"].as_i64() == Some(-2) {
                &[]
            } else {
                std::slice::from_ref(instrument)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum InstrumentMenu {
    Insert,
    Choose {
        custom: bool,
    },
    Replace {
        current: i32,
    },
    /// A plug-in or Custom instrument, which is removed before the next one goes in.
    Swap,
}

fn instrument_menu(
    session: &ProjectSession,
    track: TrackId,
    index: usize,
) -> Option<InstrumentMenu> {
    let manifest = session.document().manifest();
    let node = &manifest["tracks"][index];
    let instrument = &node["instrument"];
    if !node["frozenState"].is_null() && node["frozenState"] != "" {
        return None;
    }
    if !instrument["pluginId"].is_null() || instrument["kind"].as_i64() == Some(20) {
        return Some(InstrumentMenu::Swap);
    }
    if instrument.is_null() || instrument["kind"].as_i64() == Some(-2) {
        return Some(InstrumentMenu::Insert);
    }
    let current = builtin_kind(DeviceKind::Instrument, instrument)?;
    if !u32::try_from(current).is_ok_and(DeviceKind::supports_builtin_instrument) {
        return None;
    }
    if pristine_instrument(instrument) {
        let insert = Command::InsertDevice {
            track,
            kind: DeviceKind::Instrument,
            builtin_kind: 20,
            index: 0,
        };
        // Inserting Custom over the default Synth must leave all indexed controls intact.
        let custom = session
            .preview(session.stamp(), &[insert])
            .is_ok_and(|preview| {
                let after = preview.document().manifest();
                manifest["master"] == after["master"]
                    && array(&manifest["tracks"])
                        .iter()
                        .zip(array(&after["tracks"]))
                        .enumerate()
                        .all(|(position, (before, after))| {
                            if position == index {
                                before.as_object().is_some_and(|fields| {
                                    fields.iter().all(|(key, value)| {
                                        key == "instrument" || *value == after[key]
                                    })
                                })
                            } else {
                                before == after
                            }
                        })
            });
        return Some(InstrumentMenu::Choose { custom });
    }
    if matches!(current, 3 | 4) {
        // The session checks nested devices and rack routes using the saved rack state.
        let replace = Command::ReplaceBuiltinInstrument { track, kind: 0 };
        session.preview(session.stamp(), &[replace]).ok()?;
    }
    Some(InstrumentMenu::Replace { current })
}

fn is_plugin(card: Card<'_>) -> bool {
    kind(card) == Some(-1) || card.value["pluginId"].is_string()
}

fn kind(card: Card<'_>) -> Option<i32> {
    builtin_kind(card.stage, card.value)
}

/// ProjectSession and the renderer treat an omitted instrument as the default Synth.
pub(crate) fn instrument_control_kind(node: &Value) -> Option<i32> {
    if !node["pluginId"].is_null() || !(node.is_object() || node.is_null()) {
        return None;
    }
    if node["kind"].is_null() {
        return Some(0);
    }
    builtin_kind(DeviceKind::Instrument, node)
}

pub(crate) fn builtin_kind(stage: DeviceKind, value: &Value) -> Option<i32> {
    let field = match stage {
        DeviceKind::Audio => "builtinKind",
        DeviceKind::Midi | DeviceKind::Instrument => "kind",
    };
    value[field]
        .as_i64()
        .and_then(|kind| i32::try_from(kind).ok())
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// Tells the command palette that a chain card, not a view, has the keyboard.
fn keep_palette_focus(ui: &Ui, title: &egui::Response) {
    if title.has_focus() {
        ui.data_mut(|data| data.insert_temp(egui::Id::new("palette-chain-focus"), title.id));
    }
}

/// Master holds devices without a row in the track array.
pub(crate) fn device_owner(session: &ProjectSession, track: TrackId) -> Option<(&Value, String)> {
    let manifest = session.document().manifest();
    if track == TrackId::MASTER {
        let master = &manifest["master"];
        return Some((master, master_name(master).unwrap_or("Master").into()));
    }
    let index = session.track_index(track)?;
    let node = manifest["tracks"].get(index)?;
    Some((node, track_name(node, index)))
}

/// The name the project gives its Master, when it has one of its own.
pub(crate) fn master_name(master: &Value) -> Option<&str> {
    let name = master["name"].as_str();
    name.filter(|name| !name.trim().is_empty())
}

fn track_name(track: &Value, index: usize) -> String {
    track["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Track {}", index + 1))
}

#[cfg(not(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
impl DeviceEditor {
    pub(crate) fn approved_instrument_name(
        &self,
        _generation: u64,
        _id: ndms_session::PluginId,
    ) -> Option<String> {
        None
    }
}

pub(crate) fn device_name(slug: &str) -> String {
    slug.split('-')
        .map(|part| match part {
            "eq" => "EQ".to_owned(),
            "eq3" => "EQ Three".to_owned(),
            "midi" => "MIDI".to_owned(),
            _ => {
                let mut chars = part.chars();
                chars
                    .next()
                    .map(|first| format!("{}{}", first.to_uppercase(), chars.as_str()))
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn registered_slug(stage: DeviceKind, kind: i32) -> Option<&'static str> {
    match stage {
        DeviceKind::Audio => u32::try_from(kind).ok().and_then(ndms_effects::builtin_id),
        DeviceKind::Instrument => ndms_instruments::REGISTRATIONS
            .iter()
            .find(|registration| registration.kind == kind)
            .map(|registration| registration.slug),
        DeviceKind::Midi => midi_kind(kind).map(ndms_midi_effects::MidiEffectKind::slug),
    }
}

fn midi_kind(kind: i32) -> Option<ndms_midi_effects::MidiEffectKind> {
    usize::try_from(kind)
        .ok()
        .and_then(|index| ndms_midi_effects::MidiEffectKind::ALL.get(index).copied())
}

/// The name the card shows for a device outside the built-in catalogs.
pub(crate) fn device_label(id: DeviceId, stage: DeviceKind, slot: usize, value: &Value) -> String {
    card_name(Card {
        id,
        stage,
        slot,
        value,
    })
}

fn card_name(card: Card<'_>) -> String {
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    if plugins::plugin_id(card) == Some(ndms_plugins::PluginId::AppleLowPass) {
        return "Apple Lowpass".into();
    }
    if kind(card) == Some(-1) || card.value["pluginId"].is_string() {
        if let Some(name) = card.value["pluginName"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
        {
            return name.to_owned();
        }
        return card.value["pluginId"]
            .as_str()
            .map(|id| legacy_plugin_name(id).unwrap_or(id))
            .filter(|name| !name.is_empty())
            .unwrap_or("Missing plug-in identifier")
            .to_owned();
    }
    if let Some(kind) = crate::custom_devices::kind(card.stage, card.value) {
        return match kind {
            ndms_custom::Kind::Audio => "Custom Audio Effect",
            ndms_custom::Kind::Midi => "Custom MIDI Effect",
            ndms_custom::Kind::Instrument => "Custom Instrument",
        }
        .into();
    }
    if let Some(rack) = rack_kind(card) {
        return match rack {
            ndms_racks::RackKind::Instrument => "Instrument Rack",
            ndms_racks::RackKind::Drum => "Drum Rack",
            ndms_racks::RackKind::Audio => "Audio Effect Rack",
            ndms_racks::RackKind::Midi => "MIDI Effect Rack",
        }
        .into();
    }
    if external_midi(card) {
        return "External MIDI".into();
    }
    kind(card)
        .and_then(|kind| registered_slug(card.stage, kind))
        .map(device_name)
        .unwrap_or_else(|| match kind(card) {
            Some(kind) => format!("Unrecognized device ({kind})"),
            None => "Unrecognized device".into(),
        })
}

fn legacy_plugin_name(id: &str) -> Option<&str> {
    let (format, rest) = id.split_once('-')?;
    if !matches!(format, "VST" | "VST2" | "VST3" | "AudioUnit" | "CLAP") {
        return None;
    }
    let (rest, uid) = rest.rsplit_once('-')?;
    let (name, path_hash) = rest.rsplit_once('-')?;
    [path_hash, uid]
        .iter()
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some(name)
}

fn unsupported(card: Card<'_>) -> Option<&'static str> {
    if kind(card) == Some(-1) || card.value["pluginId"].is_string() {
        return Some(
            "Plug-in processing and native editor are unavailable here. Saved state is retained.",
        );
    }
    match (card.stage, kind(card)) {
        (DeviceKind::Audio, Some(kind))
            if u32::try_from(kind).is_ok_and(ndms_effects::builtin_is_supported) =>
        {
            None
        }
        (DeviceKind::Audio, Some(_)) => Some("This audio processor is unavailable."),
        (_, Some(kind)) if registered_slug(card.stage, kind).is_some() => None,
        _ => Some("This device kind is unsupported."),
    }
}

pub(crate) fn authoring_instruments()
-> impl Iterator<Item = &'static ndms_instruments::Registration> {
    // Nota folded Synth and Bass into Volt for new devices. Saved cards keep their original DSP.
    ndms_instruments::REGISTRATIONS
        .iter()
        .filter(|entry| !matches!(entry.kind, 0 | 7))
}

pub(crate) fn available_devices(stage: DeviceKind) -> Vec<(i32, &'static str)> {
    let mut available: Vec<_> = match stage {
        DeviceKind::Audio => (0..)
            .map_while(|id| registered_slug(stage, id).map(|slug| (id, slug)))
            .filter(|(id, _)| ndms_effects::builtin_is_supported(*id as u32))
            .collect(),
        DeviceKind::Instrument => authoring_instruments()
            .map(|registration| (registration.kind, registration.slug))
            .collect(),
        DeviceKind::Midi => ndms_midi_effects::MidiEffectKind::ALL
            .iter()
            .map(|kind| (*kind as i32, kind.slug()))
            .collect(),
    };
    let racks: &[(i32, &'static str)] = match stage {
        DeviceKind::Audio => &[(5, "audio-effect-rack")],
        DeviceKind::Instrument => &[(3, "instrument-rack"), (4, "drum-rack")],
        DeviceKind::Midi => &[(6, "midi-effect-rack")],
    };
    available.splice(..0, racks.iter().copied());
    available.push(match stage {
        DeviceKind::Audio => (28, "custom-audio-effect"),
        DeviceKind::Midi => (7, "custom-midi-effect"),
        DeviceKind::Instrument => (20, "custom-instrument"),
    });
    available
}

fn device_picker(
    ui: &mut Ui,
    label: &str,
    devices: impl IntoIterator<Item = (i32, &'static str)>,
) -> Option<i32> {
    let mut selected = None;
    ui.menu_button(label, |ui| {
        ScrollArea::vertical().max_height(270.0).show(ui, |ui| {
            for (kind, slug) in devices {
                if ui.button(device_name(slug)).clicked() {
                    selected = Some(kind);
                    ui.close();
                }
            }
        });
    });
    selected
}

/// The built-in instruments and racks, then a submenu of plug-ins when there are any.
fn instrument_picker(
    ui: &mut Ui,
    label: &str,
    devices: impl IntoIterator<Item = (i32, &'static str)>,
    plugins: impl FnOnce() -> Vec<(String, ndms_plugins::PluginDescriptor)>,
) -> Option<device_drop::Source> {
    let mut selected = None;
    ui.menu_button(label, |ui| {
        // The order of ReplaceInstrumentMenu in Nota's DeviceChainView.Move.cs: instruments by
        // name, then the racks. Only External MIDI and Custom have no "Nota" in their name there.
        let rack = |kind| matches!(kind, 3 | 4);
        let mut devices: Vec<_> = devices
            .into_iter()
            .map(|(kind, slug)| (kind, device_name(slug)))
            .collect();
        devices.sort_by_cached_key(|(kind, name)| {
            let plain = matches!(*kind, EXTERNAL_MIDI_KIND | 20);
            (rack(*kind), !plain, name.clone())
        });
        let first_rack = devices.iter().position(|(kind, _)| rack(*kind));
        // A menu starts at 400 points, which would hide the last rows in a taller window.
        let height = ui.ctx().content_rect().height() * 0.8;
        let list = ScrollArea::vertical()
            .max_height(height)
            .min_scrolled_height(height);
        list.show(ui, |ui| {
            for (index, (kind, name)) in devices.into_iter().enumerate() {
                if first_rack == Some(index) {
                    ui.separator();
                }
                if ui.button(name).clicked() {
                    selected = Some(device_drop::Source::Builtin(DeviceKind::Instrument, kind));
                    ui.close();
                }
            }
        });
        let plugins = plugins();
        if plugins.is_empty() {
            return;
        }
        ui.separator();
        ui.menu_button("Plug-ins", |ui| {
            ScrollArea::vertical().max_height(270.0).show(ui, |ui| {
                for (label, plugin) in plugins {
                    if ui.button(label).clicked() {
                        selected = Some(device_drop::Source::Plugin(
                            DeviceKind::Instrument,
                            plugin.id,
                            plugin.name,
                        ));
                        ui.close();
                    }
                }
            });
        });
    });
    selected
}

const REMOVE_KEY: f32 = 22.0;

/// The Remove key at the right end of a card's header row.
fn remove_key(ui: &mut Ui, header: egui::Rect, name: &str) -> bool {
    let size = egui::vec2(REMOVE_KEY - 4.0, header.height());
    let corner = egui::pos2(ui.max_rect().right() - size.x, header.top());
    let mut end =
        ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(corner, size)));
    end.spacing_mut().button_padding.x = 0.0;
    let key = end
        .add(Button::new("×").frame_when_inactive(false).min_size(size))
        .on_hover_text(loc("Remove device"));
    let label = crate::settings::Translation::shared(ui.ctx()).format("Remove {0}", &[name]);
    key.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, end.is_enabled(), &label)
    });
    key.clicked()
}

fn external_midi(card: Card<'_>) -> bool {
    card.stage == DeviceKind::Instrument && kind(card) == Some(EXTERNAL_MIDI_KIND)
}

fn sample_selector(ui: &mut Ui, card: Card<'_>, tracks: &[Value], commands: &mut Vec<Command>) {
    use std::{collections::BTreeMap, path::Path};

    let current = card.value["sampler"]["sample"].as_str().unwrap_or("");
    let mut choices = BTreeMap::new();
    for track in tracks {
        let slots = array(&track["sessionSlots"])
            .iter()
            .map(|slot| &slot["audio"]);
        for clip in array(&track["audioClips"]).iter().chain(slots) {
            if let Some(sample) = clip["sample"].as_str().filter(|sample| !sample.is_empty()) {
                let name = clip["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .or_else(|| Path::new(sample).file_name().and_then(|path| path.to_str()))
                    .unwrap_or(sample);
                choices.entry(sample).or_insert(name);
            }
        }
    }
    let caption = choices
        .get(current)
        .copied()
        .or_else(|| card.value["sampler"]["ndmsPreparedSample"]["name"].as_str())
        .or_else(|| {
            Path::new(current)
                .file_name()
                .and_then(|path| path.to_str())
        })
        .unwrap_or("No sample");
    ui.add(egui::Label::new(theme::secondary(format!("Sample · {caption}"))).truncate())
        .on_hover_text(if current.is_empty() {
            "No sample"
        } else {
            current
        });
    if choices.is_empty() {
        if current.is_empty() {
            ui.label(theme::secondary(
                "Drop audio here from the browser or a file manager.",
            ));
        }
        return;
    }
    ComboBox::from_id_salt("sampler-source")
        .selected_text("Choose project sample")
        .width(ui.available_width().min(185.0))
        .height(220.0)
        .show_ui(ui, |ui| {
            for (sample, name) in choices {
                if ui
                    .selectable_label(sample == current, name)
                    .on_hover_text(sample)
                    .clicked()
                    && sample != current
                {
                    commands.push(Command::SetSamplerSample {
                        device: card.id,
                        sample: sample.into(),
                    });
                }
            }
        });
}

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(crate) fn read_hosted_state(
    doc: &ndms_project::ProjectDocument,
    id: ndms_plugins::PluginId,
    reference: &str,
) -> Result<ndms_plugins::PluginState, String> {
    ndms_session::read_hosted_plugin_state(doc, id, reference).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use ndms_project::ProjectDocument;
    use ndms_session::TrackKind;

    pub(super) fn frame(
        ctx: &Context,
        editor: &mut DeviceEditor,
        session: &ProjectSession,
        track: TrackId,
        click: Option<Pos2>,
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<Command>) {
        frame_at_height(ctx, editor, session, track, click, 620.0)
    }

    pub(super) fn frame_at_height(
        ctx: &Context,
        editor: &mut DeviceEditor,
        session: &ProjectSession,
        track: TrackId,
        click: Option<Pos2>,
        height: f32,
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<Command>) {
        let events = click.map_or_else(Vec::new, |pos| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ]
        });
        let (output, commands) =
            frame_with_events_at_height(ctx, editor, session, track, events, height);
        (output.shapes, commands)
    }

    pub(super) fn frame_with_events(
        ctx: &Context,
        editor: &mut DeviceEditor,
        session: &ProjectSession,
        track: TrackId,
        events: Vec<Event>,
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<Command>) {
        let (output, commands) =
            frame_with_events_at_height(ctx, editor, session, track, events, 620.0);
        (output.shapes, commands)
    }

    pub(super) fn frame_with_events_at_height(
        ctx: &Context,
        editor: &mut DeviceEditor,
        session: &ProjectSession,
        track: TrackId,
        events: Vec<Event>,
        height: f32,
    ) -> (egui::FullOutput, Vec<Command>) {
        let mut commands = Vec::new();
        editor.refresh(session, Some(track));
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(940.0, height))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::right("device-test")
                    .exact_width(248.0)
                    .show(ctx, |ui| {
                        let right = ui.max_rect().right();
                        editor.show(ui, session, Some(track), &mut commands);
                        assert!(
                            ui.min_rect().right() <= right + 1.0,
                            "card {:?} expanded the device strip to {} past {right}",
                            session.document().manifest()["tracks"][0]["instrument"]["kind"],
                            ui.min_rect().right()
                        );
                    });
            },
        );
        (output, commands)
    }

    pub(super) fn text_position(shapes: &[egui::epaint::ClippedShape], expected: &str) -> Pos2 {
        find_text_position(shapes, expected).unwrap_or_else(|| panic!("missing text {expected:?}"))
    }

    pub(super) fn find_text_position(
        shapes: &[egui::epaint::ClippedShape],
        expected: &str,
    ) -> Option<Pos2> {
        use egui::Shape;

        fn find(shape: &Shape, expected: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(text) if text.galley.text() == expected => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                Shape::Vec(group) => group.iter().find_map(|shape| find(shape, expected)),
                _ => None,
            }
        }

        shapes.iter().find_map(|shape| find(&shape.shape, expected))
    }

    pub(super) fn test_context() -> Context {
        let ctx = Context::default();
        let mut fonts = egui::FontDefinitions::default();
        fonts.families.insert(
            theme::display(13.0).family,
            fonts.families[&egui::FontFamily::Proportional].clone(),
        );
        ctx.set_fonts(fonts);
        ctx.style_mut(|style| style.animation_time = 0.0);
        ctx
    }

    #[test]
    fn script_effect_tracks_selection_while_the_devices_dock_is_closed() {
        let ctx = test_context();
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = serde_json::json!([
            {"type":0,"devices":[{"builtinKind":28}]},
            {"type":0,"devices":[{"builtinKind":28}]}
        ]);
        let mut workspace =
            crate::Workspace::new(document.with_manifest(manifest).unwrap(), &ctx, false);
        let mut editor = DeviceEditor::default();
        let first = workspace.session.track_id(0).unwrap();
        let second = workspace.session.track_id(1).unwrap();
        let device = workspace
            .session
            .device_id(first, DeviceKind::Audio, 0)
            .unwrap();
        editor.track_selection(Some((workspace.session.stamp().generation, first)));
        editor.select_one(Some(device));
        let select = |track| Some(crate::arrangement::Selection { track, clip: None });
        workspace.arrangement.selection = select(first);
        assert_eq!(editor.selected_for_script(&workspace), Some(device));
        workspace.arrangement.selection = select(second);
        assert_eq!(editor.selected_for_script(&workspace), None);
        workspace.arrangement.selection = None;
        assert_eq!(editor.selected_for_script(&workspace), None);
    }

    #[test]
    fn narrow_chain_bypass_commits_to_selected_device_and_undo() {
        let ctx = test_context();
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "Device check".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[
                    Command::InsertDevice {
                        track,
                        kind: DeviceKind::Midi,
                        builtin_kind: 4,
                        index: 0,
                    },
                    Command::InsertDevice {
                        track,
                        kind: DeviceKind::Audio,
                        builtin_kind: 4,
                        index: 0,
                    },
                ],
            )
            .unwrap();

        let mut editor = DeviceEditor::default();
        let (shapes, actions) = frame(&ctx, &mut editor, &session, track, None);
        assert!(actions.is_empty());
        for text in ["Velocity", "Synth", "Utility"] {
            let position = text_position(&shapes, text);
            assert!(position.x > 692.0 && position.x < 940.0, "{text}");
        }

        let velocity = text_position(&shapes, "Velocity");
        let (_, actions) = frame(&ctx, &mut editor, &session, track, Some(velocity));
        assert!(actions.is_empty());
        let id = session.device_id(track, DeviceKind::Midi, 0).unwrap();
        assert_eq!(editor.selected, Some(id));

        let (shapes, actions) = frame(&ctx, &mut editor, &session, track, None);
        assert!(actions.is_empty());
        let bypass = text_position(&shapes, "Bypass");
        assert!(bypass.y > velocity.y && bypass.y < 620.0);
        let (_, actions) = frame(&ctx, &mut editor, &session, track, Some(bypass));
        assert!(matches!(
            actions.as_slice(),
            [Command::SetDeviceBypass { device, bypassed: true }] if *device == id
        ));
        session.apply(session.stamp(), &actions).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["midiEffects"][0]["bypassed"],
            true,
        );
        session.undo(session.stamp()).unwrap();
        assert_ne!(
            session.document().manifest()["tracks"][0]["midiEffects"][0]["bypassed"],
            true,
        );
    }

    /// Nota's DeviceChainView.Shell.cs:267-274 at ea4778c2 puts a Remove key on every card.
    #[test]
    fn f0463_every_card_header_removes_its_own_device() {
        use serde_json::json;

        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{
            "type": 0, "name": "Audio",
            "devices": [{"builtinKind": 9}, {"builtinKind": 4, "folded": true}, {"builtinKind": 14}]
        }]);
        let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        for (slot, name) in ["Auto Pan", "Utility", "Ceiling"].into_iter().enumerate() {
            let device = session.device_id(track, DeviceKind::Audio, slot).unwrap();
            for key in [false, true] {
                let ctx = test_context();
                ctx.enable_accesskit();
                let mut editor = DeviceEditor::default();
                let first = session.device_id(track, DeviceKind::Audio, 0);
                editor.select_one(first);
                let mut draw = |events| {
                    frame_with_events_at_height(&ctx, &mut editor, &session, track, events, 1050.0)
                };
                let (output, _) = draw(vec![]);
                let label = format!("Remove {name}");
                let nodes = output.platform_output.accesskit_update.unwrap().nodes;
                let (id, node) = nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(label.as_str()))
                    .unwrap_or_else(|| panic!("no key to remove {name}"));
                let bounds = node.bounds().unwrap();
                let pos = Pos2::new(
                    (bounds.x0 + bounds.x1) as f32 * 0.5,
                    (bounds.y0 + bounds.y1) as f32 * 0.5,
                );
                let commands = if key {
                    draw(vec![Event::AccessKitActionRequest(
                        egui::accesskit::ActionRequest {
                            action: egui::accesskit::Action::Focus,
                            target: *id,
                            data: None,
                        },
                    )]);
                    draw(vec![Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }])
                    .1
                } else {
                    let press = |pressed| Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers: Modifiers::NONE,
                    };
                    draw(vec![Event::PointerMoved(pos), press(true)]);
                    draw(vec![press(false)]).1
                };
                assert_eq!(commands, [Command::RemoveDevice { device }], "{name} {key}");
            }
        }
    }

    #[test]
    fn f1009_audio_device_automation_menu_edits_the_selected_device() {
        use crate::control_automation::{self, Request};
        use ndms_session::AutomationTarget;
        use serde_json::json;

        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{
            "type": 0, "name": "Audio",
            "devices": [{"builtinKind": 9}, {"builtinKind": 4, "params": [6.0]}],
            "automation": [
                {"target": 2, "deviceIndex": 0, "paramIndex": 0, "points": [{"beat": 0, "value": 0.3}]},
                {"target": 2, "deviceIndex": 1, "paramIndex": 0, "points": [{"beat": 0, "value": 3.0}]}
            ]
        }]);
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 1).unwrap();
        let ctx = test_context();
        ctx.enable_accesskit();
        let mut editor = DeviceEditor::default();
        editor.select_one(Some(device));

        let mut draw = |session: &ProjectSession, events| {
            let (output, commands) =
                frame_with_events_at_height(&ctx, &mut editor, session, track, events, 1050.0);
            assert!(commands.is_empty(), "{commands:?}");
            output
        };
        let open_menu = |draw: &mut dyn FnMut(&ProjectSession, Vec<Event>) -> egui::FullOutput,
                         session| {
            let output = draw(session, vec![]);
            let gain = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .map(|(_, node)| node)
                .find(|node| node.label() == Some("Gain") && node.description().is_some())
                .expect("automated Utility gain control");
            let bounds = gain.bounds().unwrap();
            let pos = Pos2::new(
                (bounds.x0 + bounds.x1) as f32 * 0.5,
                (bounds.y0 + bounds.y1) as f32 * 0.5,
            );
            let pointer = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Secondary,
                modifiers: Modifiers::NONE,
            };
            draw(session, vec![Event::PointerMoved(pos), pointer(true)]);
            draw(session, vec![pointer(false)]);
            draw(session, vec![])
        };
        let click = |output: &egui::FullOutput, label| {
            let id = output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .unwrap_or_else(|| panic!("missing menu item {label}"))
                .0;
            Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target: id,
                data: None,
            })
        };

        let menu = open_menu(&mut draw, &session);
        draw(&session, vec![click(&menu, "Show automation")]);
        assert!(matches!(
            control_automation::take(&ctx),
            Some((_, Request::Show(Some(owner), AutomationTarget::Device { device: selected, param: 0 })))
                if owner == track && selected == device
        ));

        let menu = open_menu(&mut draw, &session);
        draw(&session, vec![click(&menu, "Reset to default")]);
        let Some((stamp, Request::Reset(command))) = control_automation::take(&ctx) else {
            panic!("expected device reset");
        };
        session.apply_manual(stamp, &[command]).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][1]["params"][0],
            0.0
        );
        assert_eq!(
            session
                .overridden_automation(Some(track))
                .collect::<Vec<_>>(),
            [1]
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][1]["params"][0],
            6.0
        );
        assert!(!session.can_undo());
    }

    #[test]
    fn audio_automation_follows_the_selected_device_after_reorder() {
        use ndms_session::AutomationTarget;

        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Automation check".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[
                    Command::InsertDevice {
                        track,
                        kind: DeviceKind::Audio,
                        builtin_kind: 4,
                        index: 0,
                    },
                    Command::InsertDevice {
                        track,
                        kind: DeviceKind::Audio,
                        builtin_kind: 9,
                        index: 1,
                    },
                ],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();

        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let open = text_position(&shapes, "Utility");
        frame(&ctx, &mut editor, &session, track, Some(open));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let expand = text_position(&shapes, "Automation");
        frame(&ctx, &mut editor, &session, track, Some(expand));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let set = text_position(&shapes, "Set point");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(set));
        assert!(matches!(commands.as_slice(), [
            Command::SetAutomationPoint {
                target: AutomationTarget::Device { device: edited, param: 0 },
                point: Some(_),
                ..
            }
        ] if device == *edited));
        session.apply(session.stamp(), &commands).unwrap();

        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let move_down = text_position(&shapes, "Move down");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(move_down));
        assert!(matches!(
            commands.as_slice(),
            [Command::MoveDevice { device: edited, index: 1 }] if device == *edited
        ));
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(session.device_id(track, DeviceKind::Audio, 1), Some(device));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        assert_eq!(editor.selected, Some(device));
        text_position(&shapes, "Beat 0.000 · 0.000");
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"][0]["deviceIndex"],
            1
        );
    }

    #[test]
    fn custom_audio_card_saves_a_validated_draft_then_requires_approval() {
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "DSP".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 28,
                    index: 0,
                }],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let click = |editor: &mut DeviceEditor, session: &ProjectSession, label| {
            let (shapes, _) = frame(&ctx, editor, session, track, None);
            let at = text_position(&shapes, label);
            frame(&ctx, editor, session, track, Some(at)).1
        };
        assert!(click(&mut editor, &session, "Custom Audio Effect").is_empty());
        assert!(click(&mut editor, &session, "Write source").is_empty());
        assert!(click(&mut editor, &session, "Validate draft").is_empty());
        let commands = click(&mut editor, &session, "Save source");
        assert!(
            matches!(&commands[..], [Command::SetCustomDeviceSource {device: id, ..}] if *id == device)
        );
        assert!(editor.poll_custom_action().is_none());
        session.apply(session.stamp(), &commands).unwrap();
        frame(&ctx, &mut editor, &session, track, None);
        let inspect = editor.poll_custom_action().expect("inspect saved version");
        assert!(matches!(
            inspect,
            crate::custom_devices::Action::Inspect { .. }
        ));

        let mut playback = crate::playback::Playback::default();
        editor.receive_custom_notice(playback.apply_custom_action(&session, inspect));
        assert!(!playback.playing);
        assert!(click(&mut editor, &session, "Approve this version").is_empty());
        let approve = editor.poll_custom_action().expect("explicit approval");
        assert!(matches!(
            approve,
            crate::custom_devices::Action::Approve { .. }
        ));
        editor.receive_custom_notice(playback.apply_custom_action(&session, approve));
        let plan = playback.hosted_plan(&session).unwrap();
        assert!(plan.has_custom());
        assert!(
            plan.prepare_custom_offline(session.document(), 48_000)
                .is_ok()
        );
        assert!(!playback.playing);
    }

    #[test]
    fn instrument_refresh_reads_session_staged_parameter_and_undo() {
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "Native state check".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let first = |editor: &DeviceEditor| {
            editor
                .instrument_values
                .as_ref()
                .unwrap()
                .values
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()[0]
        };
        editor.refresh(&session, Some(track));
        let original = first(&editor);
        let desired = if original == 0.25 { 0.75 } else { 0.25 };
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: f64::from(desired),
                }],
            )
            .unwrap();
        editor.refresh(&session, Some(track));
        assert_eq!(first(&editor), desired);
        assert!(
            session.document().manifest()["tracks"][0]["instrument"]["state"]
                .as_str()
                .is_some_and(|state| state.starts_with("plugin-states/"))
        );
        session.undo(session.stamp()).unwrap();
        editor.refresh(&session, Some(track));
        assert_eq!(first(&editor), original);
    }

    #[test]
    fn compressor_sidechain_picker_writes_and_clears_an_actual_track() {
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sidechain.nota");
        std::fs::create_dir_all(root.join("samples")).unwrap();
        let mut key = vec![[0.0; 2]; 4096];
        key[777..2048].fill([0.8; 2]);
        for (name, frames) in [("program", vec![[0.05; 2]; 4096]), ("key", key)] {
            ndms_media::Audio {
                sample_rate: 48_000,
                frames,
            }
            .write_wav(&root.join(format!("samples/{name}.wav")))
            .unwrap();
        }
        std::fs::write(
            root.join("project.json"),
            serde_json::json!({
                "formatVersion": 39,
                "tracks": [
                    {"type": 0, "name": "Main input",
                     "audioClips": [{"sample": "samples/program.wav", "startBeat": 0}],
                     "devices": [{"builtinKind": 1, "params": [-20, 8, 0.1, 20, 0, 0, 100, 1]}]},
                    {"type": 0, "name": "Key input", "mainOutput": -1,
                     "audioClips": [{"sample": "samples/key.wav", "startBeat": 0}]}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&root).unwrap());
        let track = session.track_id(0).unwrap();
        let source = session.track_id(1).unwrap();
        let render = |session: &ProjectSession| {
            ndms_engine::Renderer::prepare(session.document(), 48_000)
                .unwrap()
                .render(4096, 128)
                .unwrap()
                .frames
        };
        let internal_pcm = render(&session);
        assert!(internal_pcm[1024][0] > 0.03);
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let compressor = text_position(&shapes, "Compressor");
        frame(&ctx, &mut editor, &session, track, Some(compressor));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let picker = text_position(&shapes, "Internal");
        frame(&ctx, &mut editor, &session, track, Some(picker));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let key = text_position(&shapes, "Key input");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(key));
        assert!(matches!(
            commands.as_slice(),
            [Command::SetDeviceSidechain { device: edited, source: Some(key) }]
                if device == *edited && source == *key
        ));
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["sidechainSource"],
            1
        );
        let keyed_pcm = render(&session);
        assert_eq!(keyed_pcm[..777], internal_pcm[..777]);
        assert!(keyed_pcm[1024][0] > 0.0 && keyed_pcm[1024][0] < internal_pcm[1024][0] / 2.0);
        assert!(keyed_pcm[4095][0] > keyed_pcm[1024][0]);
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let picker = text_position(&shapes, "Key input");
        frame(&ctx, &mut editor, &session, track, Some(picker));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let internal = text_position(&shapes, "Internal");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(internal));
        assert!(matches!(
            commands.as_slice(),
            [Command::SetDeviceSidechain { device: edited, source: None }] if device == *edited
        ));
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["sidechainSource"],
            -1
        );
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        text_position(&shapes, "Internal");
        assert_eq!(render(&session), internal_pcm);

        session.undo(session.stamp()).unwrap();
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        text_position(&shapes, "Key input");
        assert_eq!(render(&session), keyed_pcm);
        session.undo(session.stamp()).unwrap();
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        text_position(&shapes, "Internal");
        assert_eq!(render(&session), internal_pcm);
        assert!(!session.can_undo());

        session
            .apply_manual(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 19,
                    value: 0.,
                }],
            )
            .unwrap();
        let unkeyed = session.document().manifest().clone();
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let picker = text_position(&shapes, "Internal");
        frame(&ctx, &mut editor, &session, track, Some(picker));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let key = text_position(&shapes, "Key input");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(key));
        session.apply_manual(session.stamp(), &commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["params"][19],
            1.
        );
        assert_eq!(render(&session), keyed_pcm);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &unkeyed);
        session.redo(session.stamp()).unwrap();
        assert_eq!(render(&session), keyed_pcm);
    }

    #[test]
    fn missing_plugins_display_names_and_round_trip_opaque_state() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.nota");
        let state = b"opaque native state\x00\xff";
        let reference = "plugin-states/original.bin";
        std::fs::create_dir_all(source.join("plugin-states")).unwrap();
        std::fs::write(source.join(reference), state).unwrap();

        let modern_id = "vst3:4e444d53544553544741494e56335431";
        let legacy_id = "VST3-Legacy-Test Gain-1a2b-3c4d";
        let manifest = serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "devices": [
                {"builtinKind": -1, "pluginId": modern_id, "pluginName": "Saved Gain",
                 "state": reference, "opaqueState": {"futureFlag": true}},
                {"builtinKind": -1, "pluginId": legacy_id, "state": reference}
            ]}]
        });
        std::fs::write(
            source.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        let original = ProjectDocument::open(&source).unwrap();
        let copy = ndms_storage::save_as(&original, &root.path().join("copy.nota")).unwrap();
        for document in [original, copy] {
            let session = ProjectSession::new(document);
            let track = session.track_id(0).unwrap();
            let ctx = test_context();
            let mut editor = DeviceEditor::default();
            let (shapes, commands) = frame(&ctx, &mut editor, &session, track, None);
            for name in ["Saved Gain", "Legacy-Test Gain"] {
                text_position(&shapes, name);
            }
            assert!(commands.is_empty());
            let devices = &session.document().manifest()["tracks"][0]["devices"];
            assert_eq!(devices[0]["pluginId"], modern_id);
            assert_eq!(devices[0]["pluginName"], "Saved Gain");
            assert_eq!(
                devices[0]["opaqueState"],
                manifest["tracks"][0]["devices"][0]["opaqueState"]
            );
            assert_eq!(devices[1]["pluginId"], legacy_id);
            assert!(devices[1].get("pluginName").is_none());
            for device in devices.as_array().unwrap() {
                let path = session
                    .document()
                    .resolve_bundle_file(device["state"].as_str().unwrap())
                    .unwrap();
                assert_eq!(std::fs::read(path).unwrap(), state);
            }
        }
        assert_eq!(std::fs::read(source.join(reference)).unwrap(), state);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn plugin_processing_requires_an_explicit_exact_device_approval() {
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Plugin consent".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let plugin_id = ndms_plugins::PluginId::AppleLowPass;
        session
            .apply(
                session.stamp(),
                &[Command::InsertHostedPlugin {
                    track,
                    index: 0,
                    plugin_id,
                }],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let card = text_position(&shapes, "Apple Lowpass");
        frame(&ctx, &mut editor, &session, track, Some(card));
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        assert!(editor.poll_plugin(&ctx, Some(&session)).is_none());
        assert!(editor.poll_runtime_approval().is_none());
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["bypassed"],
            true
        );
        let enable = text_position(&shapes, "Allow Apple Lowpass processing");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(enable));
        assert!(commands.is_empty());
        let (approval, processing) = editor.poll_runtime_approval().unwrap();
        assert!(processing == HostedProcessing::Allow);
        assert_eq!(approval.stamp, session.stamp());
        assert_eq!(approval.track, track);
        assert_eq!(approval.device, device);
        assert_eq!(approval.plugin_id, plugin_id);
        assert!(approval.binary.is_none());
        assert!(editor.poll_runtime_approval().is_none());
        // Requesting permission alone must not enable an unapproved processor.
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let bypass = text_position(&shapes, "Bypass");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(bypass));
        assert!(commands.is_empty());
        editor.confirm_hosted_processing(&approval);
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let bypass = text_position(&shapes, "Bypass");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(bypass));
        assert!(matches!(
            commands.as_slice(),
            [Command::SetDeviceBypass { device: edited, bypassed: false }] if *edited == device
        ));
        assert!(editor.poll_plugin(&ctx, Some(&session)).is_none());
    }

    /// The chain is a vertical list here, so the wheel moves it up and down.
    #[test]
    fn f2154_the_wheel_scrolls_the_device_chain() {
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let create = Command::CreateTrack {
            kind: TrackKind::Audio,
            name: "Long chain".into(),
        };
        session.apply(session.stamp(), &[create]).unwrap();
        let track = session.track_id(0).unwrap();
        for index in 0..12 {
            let insert = Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
                index,
            };
            session.apply(session.stamp(), &[insert]).unwrap();
        }
        let titles = |shapes: &[egui::epaint::ClippedShape]| {
            shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Utility" => Some(text.pos.y),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let before = titles(&shapes);
        let over = text_position(&shapes, "Utility");
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -40.0),
            modifiers: Modifiers::NONE,
        };
        let events = vec![Event::PointerMoved(over), wheel];
        let (_, edits) = frame_with_events(&ctx, &mut editor, &session, track, events);
        assert!(edits.is_empty());
        for _ in 0..12 {
            frame(&ctx, &mut editor, &session, track, None);
        }
        let after = titles(&frame(&ctx, &mut editor, &session, track, None).0);
        assert!(after[0] < before[0] - 20.0, "{before:?} {after:?}");
    }
}
