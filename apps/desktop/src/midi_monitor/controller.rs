// SPDX-License-Identifier: AGPL-3.0-only
// Controller feedback behavior adapted from Nota DAW Team and contributors.

mod handshake;
mod pages;
pub(crate) use pages::{EditedPages, editor::menu as page_menu};
pub(super) mod song;
pub(super) use song::{controller_menu, has_knob_menu, knob_menu, target_item, target_menu};

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use eframe::egui::{self, Context, RichText, Ui};
use ndms_io::{
    MidiEvent, MidiInputPoll, MidiInventory, MidiOutput, MidiPortInfo, midi_host_delta_frames,
    midi_host_time,
};
use ndms_session::{Command, LaunchMapping, LaunchTarget, ProjectSession, Stamp, TrackId};

use super::cue_learn::{Target as CuePick, Transport};
use super::mapping::{
    Control, ControlEdit, Edits, Kind, LearnTarget, Parameter, Port, Preferences, Signal, Source,
    device, track_name,
};
use super::profiles::{Catalog, Editor, Overrides, ProfileAction, ProfileFiles, Runtime, Wizard};
use super::{
    GamepadActivity, card_learn, gamepad, hosted, minilab, rack_learn, session_launch, surface,
    tool_learn,
};
use crate::midi_inputs::Subscription;
use crate::theme::*;

pub(super) const PACKET_LIMIT: usize = 128;

#[derive(Clone, Copy)]
pub(super) struct PeerPacket {
    pub timestamp: u64,
    pub companion: bool,
}

const STORAGE_KEY: &str = "midi-controller-mappings";
const PROFILE_KEY: &str = "midi-controller-local-profile";

#[derive(Clone, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
struct OwnerProfile {
    source: Option<Port>,
    choice: Option<String>,
    pickup: Option<bool>,
    paused: bool,
}

pub(super) struct ScriptLearn {
    pub lease: Weak<()>,
    pub arm: Arc<()>,
    pub pending: Option<(rack_learn::Pick, u64)>,
}

pub(super) struct RemotePages {
    pub device: ndms_session::DeviceId,
    /// An arranged page can leave a slot empty.
    pub pages: Vec<Vec<Option<usize>>>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum LearnOrigin {
    Local,
    Remote,
}

#[derive(Default)]
pub(super) struct Controller {
    pub(super) preferences: Preferences,
    pub(super) profile: Runtime,
    pub(super) surface: surface::Surface,
    owner_profiles: Vec<OwnerProfile>,
    pub(super) profile_save_pending: bool,
    profile_editor: Option<ProfileEditor>,
    profile_editor_frame: u64,
    pub(super) verified_profile_port: Option<Port>,
    pub(super) companion_input: bool,
    minilab_pair: bool,
    minilab_movement: Option<minilab::Movement>,
    device_knobs: Vec<surface::DeviceKnob>,
    pub(super) remote_pages: Option<Arc<RemotePages>>,
    pub(super) surface_track_order: Vec<TrackId>,
    pub(super) suppress_mirrored_faders: bool,
    pub(super) profile_action: Option<(ProfileAction, u64)>,
    pub(super) applying_profile_at: Option<u64>,
    pub(super) profile_actions_enabled: bool,
    pub(super) tools_enabled: bool,
    pub(super) transport: super::profiles::Transport,
    pub(super) test: Option<TestPort>,
    pub(super) listening_paused: bool,
    pub(super) learn_armed: Option<LearnOrigin>,
    /// MIDI Learn has just started here, so the list of mappings comes into view.
    pub(super) reveal_mappings: bool,
    pub(super) script_learn: Option<ScriptLearn>,
    pub(super) profile_revision: u64,
    pub(super) connection_revision: u64,
    pub(super) activity: BTreeMap<Control, (u8, i32, u64)>,
    input: Option<Subscription>,
    input_head: Option<MidiInputPoll>,
    feedback: Option<Feedback>,
    recent_feedback: SentFeedback,
    identity_reader: ndms_io::MidiIdentityReader,
    identity_changed: bool,
    project_stamp: Option<Stamp>,
    cutoff: u64,
    was_enabled: bool,
    pub(super) pending: Option<LearnTarget>,
    pub(super) learn_since: u64,
    gamepads: gamepad::State,
    learn_error: Option<&'static str>,
    picker: LearnPicker,
    follow_selection: bool,
    held: BTreeSet<Control>,
    pub(super) learn_session: bool,
    pub(super) learn_rack: bool,
    rack_mappings: rack_learn::Mappings,
    song: song::Song,
    pages: pages::Store,
    page_focus: Option<pages::Focus>,
    page_editor: Option<pages::editor::Editor>,
    selected_track: Option<TrackId>,
    song_mapping_edit: Option<(Stamp, Command)>,
    launch_mappings: Vec<(LaunchTarget, LaunchMapping)>,
    launch_holds: session_launch::Holds<Control>,
    mapping_edit: Option<(Stamp, Command)>,
    received: u64,
    last: Option<MidiEvent>,
    pub(super) error: Option<String>,
    surface_retrying: bool,
    serial: u8,
    channel: u8,
    last_test: Option<(Control, u8, u64)>,
}

enum ProfileEditor {
    Assignments(Editor),
    Setup(Wizard),
}

impl ProfileEditor {
    fn learning(&self) -> bool {
        match self {
            Self::Assignments(editor) => editor.learning(),
            Self::Setup(_) => true,
        }
    }

    fn capture(&mut self, signal: Signal, timestamp: u64) {
        match self {
            Self::Assignments(editor) => editor.capture(signal, timestamp),
            Self::Setup(wizard) => wizard.capture(signal, timestamp),
        }
    }

    fn interrupt_capture(&mut self) {
        match self {
            Self::Assignments(editor) => editor.interrupt_capture(),
            Self::Setup(wizard) => wizard.interrupt_capture(),
        }
    }

    fn finish_capture(&mut self) {
        match self {
            Self::Assignments(editor) => editor.finish_capture(),
            Self::Setup(wizard) => wizard.finish_capture(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LearnPicker {
    Mixer(Parameter),
    Master,
    Cue,
    CueLevel,
    Transport(Transport),
    Device(device::Target),
}

impl Default for LearnPicker {
    fn default() -> Self {
        Self::Mixer(Parameter::default())
    }
}

impl Controller {
    #[cfg(test)]
    pub(super) fn queue_physical_for_test(
        &mut self,
        session: &ProjectSession,
        packets: &[[u8; 3]],
    ) {
        self.sync_project(Some(session));
        let timestamp = midi_host_time();
        self.queue_timed_for_test(
            session,
            packets.iter().map(|&packet| (timestamp, packet)),
            false,
        );
    }

    #[cfg(test)]
    pub(super) fn queue_timed_for_test(
        &mut self,
        session: &ProjectSession,
        packets: impl IntoIterator<Item = (u64, [u8; 3])>,
        stay_connected: bool,
    ) {
        self.sync_project(Some(session));
        self.was_enabled = true;
        self.input_head = None;
        let packets = packets.into_iter().map(|(timestamp, packet)| {
            let word = u32::from_be_bytes([0x20, packet[0], packet[1], packet[2]]);
            MidiEvent::new(timestamp, &[word]).unwrap()
        });
        self.connect_input(if stay_connected {
            let input = Subscription::synthetic_for_test();
            for packet in packets {
                input.queue_packet_for_test(packet);
            }
            input
        } else {
            Subscription::queued_for_test(packets)
        });
    }

    pub(super) fn advance_cutoff(&mut self) {
        let cutoff = self.applying_profile_at.unwrap_or_else(midi_host_time);
        if cutoff > self.cutoff {
            self.cutoff = cutoff;
            self.profile.clear_decoder();
        }
    }

    #[cfg(test)]
    pub(super) fn input_for_test(&self) -> &Subscription {
        self.input.as_ref().expect("synthetic controller input")
    }

    pub(super) fn input_head(&mut self) -> MidiInputPoll {
        self.sync_surface_claim();
        if self.test.is_some() {
            return MidiInputPoll::Empty;
        }
        Self::peek_input(&mut self.input, &mut self.input_head)
    }

    fn peek_input(
        input: &mut Option<Subscription>,
        head: &mut Option<MidiInputPoll>,
    ) -> MidiInputPoll {
        if let Some(head) = *head {
            return head;
        }
        let next = input
            .as_mut()
            .map_or(MidiInputPoll::Empty, Subscription::poll);
        *head = (next != MidiInputPoll::Empty).then_some(next);
        next
    }

    fn connect_input(&mut self, input: Subscription) {
        self.profile.clear_decoder();
        self.connection_revision += 1;
        self.script_learn = None;
        self.input = Some(input);
    }

    pub(super) fn input_connected(&self) -> bool {
        self.input.is_some()
    }

    pub(super) fn refresh_feedback_destination(&mut self, devices: &MidiInventory) -> Option<i32> {
        self.feedback.as_ref()?;
        if !available(&self.preferences.destination, &devices.outputs) {
            self.stop_feedback();
            self.error = Some(
                "MIDI feedback output unavailable. Refresh devices before reconnecting.".into(),
            );
            return None;
        }
        self.preferences.destination.as_ref().map(|port| port.id)
    }

    pub(super) fn verify_profile_port(&mut self, inputs: &[MidiPortInfo]) {
        self.verified_profile_port = self
            .preferences
            .source
            .as_ref()
            .filter(|source| self.input.is_some() && unique_profile_port(source, inputs))
            .cloned();
    }

    pub(super) fn rematch_profile(&mut self, catalog: &Catalog) {
        if let Some(source) = self.preferences.source.as_ref()
            && self.profile.rematch_input(
                catalog,
                &source.name,
                true,
                self.verified_profile_port
                    .as_ref()
                    .filter(|verified| *verified == source),
            )
        {
            self.profile_configuration_changed();
            self.close_profile_editor();
            self.clear_profile_activity();
            self.release_surface();
            self.release_minilab();
        }
        self.sync_surface_claim();
    }

    pub(super) fn sync_surface_claim(&self) {
        if let Some(input) = &self.input {
            input.set_surface_claim(
                self.test.is_none()
                    && !self.listening_paused
                    && (self.profile.claims_port() || self.profile_learning()),
            );
        }
    }

    pub(super) fn show_profile_editor(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        files: &mut ProfileFiles,
        overrides: &mut Overrides,
        capture_active: bool,
        verify_port: impl FnOnce(&Port) -> bool,
    ) -> bool {
        if self.listening_paused || self.input.is_none() {
            return false;
        }
        let setup_available = !capture_active
            && self.verified_profile_port.is_some()
            && self.verified_profile_port == self.preferences.source;
        if let Some(ProfileEditor::Setup(wizard)) = &self.profile_editor
            && (!setup_available
                || Some(&wizard.port) != self.preferences.source.as_ref()
                || wizard.editing() != self.profile.active.is_some()
                || !wizard.editing() && self.profile.choice.is_some())
        {
            self.close_profile_editor();
        }
        let was_learning = self.profile_learning();
        if self.profile_editor.is_none() {
            if let Some(profile) = &self.profile.active {
                if profile.has_editable_assignments()
                    && ui
                        .button(crate::settings::loc("Edit controller assignments…"))
                        .clicked()
                {
                    self.profile_editor =
                        Editor::new(profile, overrides).map(ProfileEditor::Assignments);
                }
            } else if let Some(source) = &self.preferences.source
                && self.profile.choice.is_none()
                && self.verified_profile_port.as_ref() == Some(source)
                && ui
                    .add_enabled(
                        setup_available,
                        egui::Button::new(crate::settings::loc("Set up controller…")),
                    )
                    .on_disabled_hover_text(crate::settings::loc(
                        "Finish recording before setting up a controller.",
                    ))
                    .clicked()
            {
                self.profile_editor = Some(ProfileEditor::Setup(Wizard::new(source.clone())));
            }
        }
        self.profile_editor_frame = ui.ctx().cumulative_frame_nr();
        let Some(editor) = &mut self.profile_editor else {
            return false;
        };
        let id = ui.make_persistent_id("controller-profile-editor");
        let mut relearn = false;
        let result = ui
            .scope_builder(egui::UiBuilder::new().id(id), |ui| match editor {
                ProfileEditor::Assignments(editor) => {
                    if editor.can_relearn() {
                        relearn = ui
                            .add_enabled(
                                setup_available,
                                egui::Button::new(crate::settings::loc("Learn everything again…")),
                            )
                            .on_disabled_hover_text(crate::settings::loc(
                                "Finish recording and verify this MIDI input to start setup.",
                            ))
                            .clicked();
                    }
                    editor.show(ui, overrides)
                }
                ProfileEditor::Setup(wizard) => wizard.show(ui, catalog, files, |port| {
                    verify_port(port)
                        && Self::drain_setup_input(&mut self.input, &mut self.input_head)
                }),
            })
            .inner;
        if relearn
            && let Some(port) = &self.verified_profile_port
            && let Some(ProfileEditor::Assignments(editor)) = self.profile_editor.take()
        {
            self.profile_editor = Some(ProfileEditor::Setup(Wizard::relearn(port.clone(), editor)));
        } else if let Some(saved) = result {
            if let Some(ProfileEditor::Setup(wizard)) = &mut self.profile_editor
                && let Some(editor) = wizard.finish_edit(saved)
            {
                self.profile_editor = Some(ProfileEditor::Assignments(editor));
                self.sync_profile_learning(was_learning);
                return false;
            }
            self.close_profile_editor();
            return saved;
        }
        self.sync_profile_learning(was_learning);
        false
    }

    fn drain_setup_input(
        input: &mut Option<Subscription>,
        head: &mut Option<MidiInputPoll>,
    ) -> bool {
        // The wizard still owns the port. Preserve loss/disconnect for the normal input poll.
        for _ in 0..PACKET_LIMIT {
            match Self::peek_input(input, head) {
                MidiInputPoll::Empty => return input.is_some(),
                MidiInputPoll::Event(_) => *head = None,
                MidiInputPoll::Overrun | MidiInputPoll::Disconnected => return false,
            }
        }
        false
    }

    pub(super) fn cancel_profile_setup(&mut self) {
        if matches!(self.profile_editor, Some(ProfileEditor::Setup(_))) {
            self.close_profile_editor();
        }
    }

    pub(super) fn finish_profile_ui(&mut self, ctx: &Context) {
        if self.profile_editor_frame != ctx.cumulative_frame_nr() || self.listening_paused {
            self.close_profile_editor();
        }
    }

    fn close_profile_editor(&mut self) {
        let was_learning = self.profile_learning();
        self.profile_editor = None;
        self.sync_profile_learning(was_learning);
    }

    pub(super) fn profile_learning(&self) -> bool {
        self.profile_editor
            .as_ref()
            .is_some_and(ProfileEditor::learning)
    }

    fn sync_profile_learning(&mut self, was_learning: bool) {
        if self.profile_learning() != was_learning {
            self.profile_configuration_changed();
            self.pending = None;
            self.sync_surface_claim();
            self.clear_profile_activity();
        }
    }

    pub(super) fn clear_profile_activity(&mut self) {
        self.held.clear();
        self.profile.clear_decoder();
        self.surface.clear_gestures();
        self.minilab_movement = None;
        if let Some(feedback) = &mut self.feedback {
            feedback.minilab.invalidate_focus();
        }
        self.cutoff = midi_host_time();
        if let Some(test) = &mut self.test {
            test.queued.clear();
        }
    }

    pub(super) fn profile_configuration_changed(&mut self) {
        self.song.revoke();
        self.profile_revision += 1;
        self.script_learn = None;
    }

    pub(super) fn arm(&mut self, armed: Option<LearnOrigin>) {
        self.learn_armed = armed;
        if armed.is_none() {
            self.pending = None;
            self.learn_error = None;
        }
    }

    pub(super) fn prepare_midi_cards(&self, ctx: &Context, session: Option<&ProjectSession>) {
        self.prepare_controller_menu(ctx, session);
        let state = session
            .filter(|_| self.learn_input_available() && !self.profile_learning())
            .map(|session| card_learn::State {
                stamp: session.stamp(),
                connection: self.connection_revision,
                armed: self.learn_armed.is_some(),
                pending: match &self.pending {
                    Some(LearnTarget::Device(target)) => target.card_parameter(),
                    _ => None,
                },
                mapped: if self.learn_armed.is_some() {
                    self.preferences
                        .bindings
                        .iter()
                        .filter(|binding| {
                            binding.visible(self.preferences.source.as_ref(), Some(session))
                        })
                        .filter_map(|binding| {
                            Some((binding.card_parameter()?, binding.source_label()?))
                        })
                        .collect()
                } else {
                    BTreeMap::new()
                },
                picked: self
                    .pending
                    .as_ref()
                    .and_then(|target| target.control(session)),
                assigned: if self.learn_armed.is_some() {
                    self.preferences
                        .bindings
                        .iter()
                        .filter(|binding| {
                            binding.visible(self.preferences.source.as_ref(), Some(session))
                        })
                        .filter_map(|binding| binding.control(session))
                        .chain(
                            self.song
                                .targets()
                                .filter_map(|target| target.control(session)),
                        )
                        .collect()
                } else {
                    Vec::new()
                },
                error: self.learn_error,
            });
        card_learn::prepare(ctx, state);
    }

    fn handle_midi_card(&mut self, ctx: &Context, session: Option<&ProjectSession>, enabled: bool) {
        let Some((state, intent)) = card_learn::take(ctx) else {
            return;
        };
        let Some(session) = session.filter(|s| s.stamp() == state.stamp) else {
            return;
        };
        if state.connection != self.connection_revision || state.armed != self.learn_armed.is_some()
        {
            return;
        }
        if state.armed && matches!(intent, card_learn::Intent::Toggle) {
            self.arm(None);
        } else if enabled && !self.profile_learning() && self.learn_input_available() {
            match intent {
                card_learn::Intent::Toggle => {
                    self.pending = None;
                    self.learn_error = None;
                    self.arm(Some(LearnOrigin::Local));
                    self.reveal_mappings = true;
                }
                card_learn::Intent::Cancel if state.armed => {
                    let pending = self
                        .pending
                        .as_ref()
                        .and_then(|target| target.control(session));
                    if pending.is_some() && pending == state.picked {
                        self.pending = None;
                    }
                }
                card_learn::Intent::PickControl(target) if state.armed => {
                    if let Some(target) = LearnTarget::from_control(target, session) {
                        self.learn_target(target);
                    }
                }
                card_learn::Intent::Pick(track, device, index) if state.armed => {
                    if let Some(target) = device::Target::for_card(session, track, device, index) {
                        self.learn_target(LearnTarget::Device(target));
                    }
                }
                _ => {}
            }
        }
    }

    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut controller = Self::load_at(storage, STORAGE_KEY, PROFILE_KEY);
        controller.song.load_defaults(storage);
        controller.pages.load(storage);
        controller
    }

    pub(super) fn load_at(
        storage: Option<&dyn eframe::Storage>,
        mappings: &str,
        profile: &str,
    ) -> Self {
        let mut preferences: Preferences = storage
            .and_then(|storage| eframe::get_value(storage, mappings))
            .unwrap_or_default();
        preferences.validate();
        let owner_profiles = storage
            .and_then(|storage| {
                eframe::get_value(storage, profile).or_else(|| {
                    eframe::get_value::<OwnerProfile>(storage, profile)
                        .filter(|entry| entry.source.is_some())
                        .map(|entry| vec![entry])
                })
            })
            .unwrap_or_default();
        let mut controller = Self {
            preferences,
            owner_profiles,
            ..Self::default()
        };
        controller.restore_owner_profile();
        controller
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        self.save_at(storage, STORAGE_KEY, PROFILE_KEY);
        self.song.save_defaults(storage);
        self.pages.save(storage);
    }

    pub(super) fn save_at(&self, storage: &mut dyn eframe::Storage, mappings: &str, profile: &str) {
        let mut preferences = self.preferences.clone();
        preferences.validate();
        preferences.discard_session_only_bindings();
        eframe::set_value(storage, mappings, &preferences);
        eframe::set_value(storage, profile, &self.owner_profiles);
    }

    pub(super) fn approved_surface(&self, id: &str, switching: bool, changes: bool) -> bool {
        if self.test.is_some() {
            return true;
        }
        self.preferences.source.is_some()
            && self.input.is_some()
            && self.verified_profile_port.is_some()
            && self.verified_profile_port == self.preferences.source
            && (changes
                || self.owner_profiles.iter().any(|saved| {
                    saved.source == self.preferences.source && saved.choice.as_deref() == Some(id)
                }))
            && (!switching || self.feedback.is_none())
    }

    fn restore_owner_profile(&mut self) {
        let saved = self
            .owner_profiles
            .iter()
            .find(|entry| entry.source == self.preferences.source);
        self.profile.choice = saved.and_then(|entry| entry.choice.clone());
        self.profile.pickup_choice = saved.and_then(|entry| entry.pickup);
        self.listening_paused = saved.is_some_and(|entry| entry.paused);
    }

    /// How another connected port would be set up. It is not listening.
    pub(super) fn unselected(&self, port: Port, catalog: &Catalog) -> Self {
        let mut controller = Self {
            preferences: Preferences {
                source: Some(port.clone()),
                auto_mixer: self.preferences.auto_mixer,
                ..Default::default()
            },
            owner_profiles: self.owner_profiles.clone(),
            verified_profile_port: Some(port),
            ..Self::default()
        };
        controller.restore_owner_profile();
        controller.rematch_profile(catalog);
        controller.listening_paused = true;
        controller
    }

    pub(super) fn feedback_connected(&self) -> bool {
        self.feedback.is_some()
    }

    pub(super) fn remember_profile(&mut self) {
        if self.test.is_some() || self.preferences.source.is_none() {
            return;
        }
        let updated = OwnerProfile {
            source: self.preferences.source.clone(),
            choice: self.profile.choice.clone(),
            pickup: self.profile.pickup_choice,
            paused: self.listening_paused,
        };
        if let Some(saved) = self
            .owner_profiles
            .iter_mut()
            .find(|entry| entry.source == updated.source)
        {
            if *saved == updated {
                return;
            }
            *saved = updated;
        } else {
            self.owner_profiles.push(updated);
        }
        self.profile_save_pending = true;
    }

    pub(super) fn show_profile(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let previous = (self.profile.choice.clone(), self.profile.pickup_choice);
        catalog.show_assignment(ui, &mut self.profile, self.verified_profile_port.as_ref());
        if previous != (self.profile.choice.clone(), self.profile.pickup_choice) {
            self.profile_configuration_changed();
            self.remember_profile();
            self.surface.reset_pickup();
        }
        self.rematch_profile(catalog);
        let pages = self.page_count(&self.device_knobs);
        if self.needs_device_knobs() && pages > 1 {
            self.profile.surface_page = self.profile.surface_page.min(pages - 1);
            let label = |page: usize| match self.page_name(&self.device_knobs, page) {
                "" => format!("Page {}", page + 1),
                name => format!("Page {} · {name}", page + 1),
            };
            let labels: Vec<_> = (0..pages).map(label).collect();
            egui::ComboBox::from_id_salt("hardware-surface-page")
                .selected_text(labels[self.profile.surface_page].as_str())
                .show_ui(ui, |ui| {
                    for (page, label) in labels.iter().enumerate() {
                        ui.selectable_value(&mut self.profile.surface_page, page, label);
                    }
                });
        }
    }

    pub(super) fn surface_device_mode(&self) -> bool {
        self.profile.protocol().is_some()
            && self.profile.knob_mode() == super::profiles::Mode::Device
    }

    pub(super) fn set_device_knobs(&mut self, knobs: Vec<surface::DeviceKnob>) {
        // Mixer modes intentionally pass an empty list. Check the device on return.
        if let Some(layout) = &self.remote_pages
            && self.needs_device_knobs()
            && !layout.matches(&knobs)
        {
            self.remote_pages = None;
            self.profile.surface_page = 0;
        }
        self.surface.observe_knobs(&knobs);
        self.device_knobs = knobs;
    }

    pub(super) fn device_knob_page<'a>(
        &self,
        knobs: &'a [surface::DeviceKnob],
    ) -> Cow<'a, [surface::DeviceKnob]> {
        pages::resolve(
            &self.pages.layout,
            self.page_focus.as_ref(),
            self.profile.surface_page,
            knobs,
            self.remote_pages.as_deref(),
        )
    }

    pub(super) fn step_knob_page(&mut self, direction: i8) {
        let pages = self.page_count(&self.device_knobs);
        let next = self
            .profile
            .surface_page
            .saturating_add_signed(direction.into())
            .min(pages.saturating_sub(1));
        if next != self.profile.surface_page {
            self.profile.surface_page = next;
            self.profile.reset_pickup();
        }
    }

    pub(super) fn needs_device_knobs(&self) -> bool {
        self.profile.has_knobs() && self.profile.knob_mode() == super::profiles::Mode::Device
    }

    pub(super) fn refresh_minilab_pair(&mut self, inventory: &MidiInventory) {
        self.minilab_pair = self
            .preferences
            .source
            .as_ref()
            .zip(self.preferences.destination.as_ref())
            .is_some_and(|(source, destination)| {
                super::profiles::minilab_main_output(
                    source,
                    destination,
                    &inventory.inputs,
                    &inventory.outputs,
                )
            });
        if !self.minilab_feedback_enabled() {
            self.release_minilab();
        }
    }

    pub(super) fn minilab_feedback_enabled(&self) -> bool {
        !self.companion_input
            && self.test.is_none()
            && self.input.is_some()
            && self.feedback.is_some()
            && !self.listening_paused
            && self.profile.is_minilab()
            && self.minilab_pair
    }

    pub(super) fn minilab_feedback(&mut self, readback: Option<minilab::Readback<'_>>) {
        if !self.minilab_feedback_enabled() || readback.is_none() {
            self.release_minilab();
            return;
        }
        if let (Some(feedback), Some(readback)) = (&mut self.feedback, readback) {
            if !feedback.output.is_present() {
                self.stop_feedback();
                self.error = Some("MiniLab feedback output disconnected.".into());
                return;
            }
            feedback.minilab.update(
                readback,
                self.minilab_movement.take(),
                std::time::Instant::now(),
                |bytes| feedback.output.send_protocol(bytes).is_ok(),
            );
        }
    }

    fn release_minilab(&mut self) {
        self.minilab_movement = None;
        if let Some(feedback) = &mut self.feedback {
            feedback.release_minilab();
        }
    }

    pub(super) fn surface_feedback_enabled(&self) -> bool {
        (self.test.is_some() || (self.input.is_some() && self.feedback.is_some()))
            && !self.listening_paused
            && self.profile.protocol().is_some()
    }

    pub(super) fn surface_feedback(&mut self, readback: Option<surface::Readback<'_>>) {
        self.surface_feedback_at(readback, Instant::now());
    }

    fn surface_feedback_at(&mut self, readback: Option<surface::Readback<'_>>, now: Instant) {
        let Some(readback) = readback.filter(|_| self.surface_feedback_enabled()) else {
            self.release_surface();
            return;
        };
        if let Some(test) = &mut self.test {
            test.surface.tick_at(
                &self.surface,
                &self.profile,
                &self.surface_track_order,
                readback,
                now,
                |bytes| {
                    if surface::virtual_port_reply(bytes) {
                        append_reply(&mut test.reply, bytes);
                    }
                    true
                },
            );
            return;
        }
        let Some(feedback) = &mut self.feedback else {
            return;
        };
        let mut result = None;
        feedback.surface.tick_at(
            &self.surface,
            &self.profile,
            &self.surface_track_order,
            readback,
            now,
            |bytes| {
                if result.as_ref().is_none_or(Result::is_ok) {
                    result = Some(feedback.output.send_protocol(bytes));
                }
                matches!(result, Some(Ok(())))
            },
        );
        match result {
            Some(Err(error)) if feedback.output.is_present() => {
                feedback.surface.retry_after_failure(now);
                self.surface_retrying = true;
                let protocol = if self.profile.protocol() == Some(surface::Protocol::Hui) {
                    "HUI"
                } else {
                    "MCU"
                };
                self.error = Some(format!("{protocol} feedback will retry: {error}"));
            }
            Some(Err(error)) => {
                self.stop_feedback();
                self.error = Some(format!("MIDI feedback stopped: {error}"));
            }
            Some(Ok(())) if self.surface_retrying => {
                self.surface_retrying = false;
                self.error = None;
            }
            _ => {}
        }
    }

    fn release_surface(&mut self) {
        if let Some(test) = &mut self.test {
            test.surface.release(|bytes| {
                if surface::virtual_port_reply(bytes) {
                    append_reply(&mut test.reply, bytes);
                }
            });
        }
        if let Some(feedback) = &mut self.feedback {
            feedback.release_surface();
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        devices: &MidiInventory,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
    ) {
        self.sync_project(session);
        self.refresh_feedback_destination(devices);
        self.show_input(ui, devices);
        if let Some(last) = self.last {
            let words = last
                .words()
                .iter()
                .map(|word| format!("{word:08X}"))
                .collect::<Vec<_>>()
                .join(" ");
            ui.label(digits(
                format!("{} packets  ·  {}", self.received, words),
                11.0,
            ));
            ui.label(secondary(format!("Host time {}", last.host_time)));
        } else if self.input.is_some() {
            ui.label(secondary(crate::settings::loc("Waiting for MIDI input.")));
        }
        self.mapping_ui(ui, session, selected);
        if !self.companion_input {
            self.session_mapping_ui(ui, session);
        }
        self.show_feedback(ui, devices);
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut self.channel)
                    .prefix("Ch ")
                    .range(1..=16),
            )
            .on_hover_text(crate::settings::loc("MIDI channel for the test packet"));
            if ui
                .add_enabled(
                    self.pending.is_none()
                        && self.script_rack_pick(u64::MAX).is_none()
                        && available(&self.preferences.destination, &devices.outputs),
                    quiet_button(crate::settings::loc("Send test CC")),
                )
                .on_hover_text(crate::settings::loc(
                    "Send MIDI controller 119 to the selected port",
                ))
                .clicked()
                && let Some(id) = self.preferences.destination.as_ref().map(|port| port.id)
            {
                let channel = self.channel.clamp(1, 16);
                let value = self.serial % 127 + 1;
                let control = Control {
                    kind: Kind::Cc,
                    channel: channel - 1,
                    number: 119,
                };
                let result = MidiOutput::open(id).and_then(|mut output| {
                    let now = midi_host_time();
                    output.send(MidiEvent::new(0, &[control.word(value).unwrap()])?)?;
                    Ok(now)
                });
                match result {
                    Ok(now) => {
                        self.last_test = Some((control, value, now));
                        self.serial = value;
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
        if self.serial != 0 {
            ui.label(secondary(format!(
                "Last test sent  ·  CC 119  ·  value {}",
                self.serial
            )));
        }
        self.show_errors(ui, devices);
    }

    /// The connection without the packets, the mapping and the test message, for Settings.
    pub(super) fn show_connection(
        &mut self,
        ui: &mut Ui,
        devices: &MidiInventory,
        session: Option<&ProjectSession>,
    ) {
        self.sync_project(session);
        self.refresh_feedback_destination(devices);
        self.show_input(ui, devices);
        self.show_feedback(ui, devices);
        self.show_errors(ui, devices);
    }

    fn show_input(&mut self, ui: &mut Ui, devices: &MidiInventory) {
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            if port(ui, "Input", &mut self.preferences.source, &devices.inputs) {
                self.disconnect();
                self.error = None;
            }
            let available = available(&self.preferences.source, &devices.inputs);
            if self.input.is_some() {
                if self.listening_paused
                    && ui
                        .button(crate::settings::loc("Resume monitoring"))
                        .clicked()
                {
                    self.listening_paused = false;
                    self.remember_profile();
                    self.sync_surface_claim();
                }
                if ui
                    .add(quiet_button(crate::settings::loc("Disconnect input")))
                    .clicked()
                {
                    self.disconnect();
                }
            } else if ui
                .add_enabled(
                    available,
                    quiet_button(crate::settings::loc("Connect MIDI input")),
                )
                .clicked()
                && let Some(port) = &self.preferences.source
            {
                match Subscription::open(port.id) {
                    Ok(input) => {
                        self.connect_input(input);
                        self.sync_surface_claim();
                        self.advance_cutoff();
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
    }

    fn show_feedback(&mut self, ui: &mut Ui, devices: &MidiInventory) {
        ui.horizontal(|ui| {
            if port(
                ui,
                "Output",
                &mut self.preferences.destination,
                &devices.outputs,
            ) {
                self.stop_feedback();
                self.error = None;
            }
            let available = available(&self.preferences.destination, &devices.outputs);
            if self.feedback.is_some() {
                if ui
                    .add(quiet_button(crate::settings::loc("Disable feedback")))
                    .clicked()
                {
                    self.stop_feedback();
                }
            } else if ui
                .add_enabled(
                    available && self.input.is_some(),
                    quiet_button(crate::settings::loc("Enable feedback")),
                )
                .clicked()
                && let Some(port) = &self.preferences.destination
            {
                match MidiOutput::open(port.id) {
                    Ok(output) => {
                        self.start_feedback(FeedbackOutput::Hardware(output), Instant::now());
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
        if self.feedback.is_some() {
            ui.label(secondary(crate::settings::loc(
                "Feedback sends mapped MIDI values to the selected output.",
            )));
        }
        if self.input.is_some()
            && let Some(profile) = &self.profile.active
            && !profile.setup.is_empty()
        {
            ui.label(secondary(format!(
                "Feedback also sends the setup messages of {}.",
                profile.name
            )));
        }
    }

    fn show_errors(&self, ui: &mut Ui, devices: &MidiInventory) {
        if let Some(error) = &devices.error {
            ui.label(
                RichText::new(error)
                    .size(12.0)
                    .color(crate::theme::role("Danger")),
            );
        }
        if let Some(error) = &self.error {
            ui.label(
                RichText::new(error)
                    .size(12.0)
                    .color(crate::theme::role("Danger")),
            );
        }
    }

    pub(super) fn mapping_ui(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
    ) {
        ui.label(strong(
            if self.learn_armed.is_some() || self.script_learn_available() {
                "MIDI Learn armed"
            } else {
                "MIDI Learn"
            },
            14.0,
        ));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    self.profile.choice.is_none() && self.profile.active.is_none(),
                    egui::Checkbox::new(&mut self.preferences.auto_mixer, "Auto-map gain and pan"),
                )
                .on_hover_text(crate::settings::loc(
                    "MIDI channel 1 · CC 7 gain and CC 10 pan on the selected track",
                ))
                .changed()
            {
                self.profile_configuration_changed();
            }
        });
        ui.horizontal_wrapped(|ui| {
            // A closed mixer picker should not decode the track's entire rack tree.
            let devices = std::cell::LazyCell::new(|| {
                session
                    .into_iter()
                    .flat_map(|session| {
                        selected
                            .into_iter()
                            .chain([TrackId::MASTER])
                            .flat_map(|track| device::choices(session, track))
                    })
                    .collect::<Vec<_>>()
            });
            if !self.song.learn && self.picker == LearnPicker::Master {
                self.picker = LearnPicker::default();
            }
            let label = match self.picker {
                LearnPicker::Master => "Master volume",
                LearnPicker::Mixer(parameter) => parameter.label(),
                LearnPicker::Cue => Parameter::Cue.label(),
                LearnPicker::CueLevel => Parameter::CueLevel.label(),
                LearnPicker::Transport(button) => button.label(),
                LearnPicker::Device(target) => devices
                    .iter()
                    .find(|(device, _)| *device == target)
                    .map_or("Choose parameter", |(_, label)| label),
            };
            egui::ComboBox::from_id_salt("midi-learn-parameter")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for parameter in Parameter::ALL {
                        ui.selectable_value(
                            &mut self.picker,
                            LearnPicker::Mixer(parameter),
                            parameter.label(),
                        );
                    }
                    if self.song.learn {
                        ui.selectable_value(
                            &mut self.picker,
                            LearnPicker::Master,
                            crate::settings::loc("Master volume"),
                        );
                    }
                    ui.selectable_value(&mut self.picker, LearnPicker::Cue, Parameter::Cue.label());
                    ui.selectable_value(
                        &mut self.picker,
                        LearnPicker::CueLevel,
                        Parameter::CueLevel.label(),
                    );
                    for button in Transport::ALL {
                        ui.selectable_value(
                            &mut self.picker,
                            LearnPicker::Transport(button),
                            button.label(),
                        );
                    }
                    if !devices.is_empty() {
                        ui.separator();
                    }
                    for (target, label) in devices.iter() {
                        ui.selectable_value(&mut self.picker, LearnPicker::Device(*target), label);
                    }
                });
            let target = match self.picker {
                LearnPicker::Master => session.map(|_| (LearnTarget::Master, "Song")),
                LearnPicker::Mixer(parameter) => {
                    ui.add_enabled(
                        !self.song.learn,
                        egui::Checkbox::new(&mut self.follow_selection, "Follow track selection"),
                    );
                    session
                        .zip(selected)
                        .and_then(|(session, track)| Some((track, track_name(session, track)?)))
                        .map(|(track, name)| {
                            if self.follow_selection {
                                (LearnTarget::Selected(parameter), "Selected track")
                            } else {
                                (LearnTarget::Fixed(track, parameter), name)
                            }
                        })
                }
                LearnPicker::Cue => session.zip(selected).and_then(|(session, track)| {
                    Some((
                        LearnTarget::Fixed(track, Parameter::Cue),
                        track_name(session, track)?,
                    ))
                }),
                LearnPicker::CueLevel => session.map(|_| (LearnTarget::CueLevel, "Cue mix")),
                LearnPicker::Transport(button) => {
                    session.map(|_| (LearnTarget::Transport(button), "Transport"))
                }
                LearnPicker::Device(target) => devices
                    .iter()
                    .any(|(device, _)| *device == target)
                    .then_some((LearnTarget::Device(target), "Fixed device")),
            };
            if let Some((_, label)) = target {
                ui.label(secondary(label));
            }
            if self.pending.is_some() {
                if ui
                    .add(quiet_button(crate::settings::loc("Cancel learning")))
                    .clicked()
                {
                    self.pending = None;
                }
                ui.label(secondary(if self.song.learn && self.song.phone_connected {
                    "Move a Remote knob, XY or tilt axis, or a MIDI control."
                } else {
                    "Move a control or press a button."
                }));
            } else if self.script_rack_pick(u64::MAX).is_some() {
                if ui
                    .add(quiet_button(crate::settings::loc("Cancel learning")))
                    .clicked()
                    && let Some(learn) = &mut self.script_learn
                {
                    learn.pending = None;
                }
                ui.label(secondary(crate::settings::loc(
                    "Move a control on the selected MIDI input.",
                )));
            } else if ui
                .add_enabled(
                    (self.learn_input_available()
                        || (self.song.learn && self.song.phone_connected))
                        && target.is_some(),
                    quiet_button(crate::settings::loc("Learn")),
                )
                .clicked()
                && let Some((target, _)) = target
            {
                self.learn_target(target);
            }
        });
        if !self.companion_input
            && let Some(session) = session
        {
            self.song_ui(ui, session, selected);
            ui.add_enabled(
                self.learn_input_available(),
                egui::Checkbox::new(&mut self.learn_rack, "Learn rack mute and solo"),
            );
            if !(self.learn_rack || self.learn_armed.is_some())
                && matches!(self.pending, Some(LearnTarget::Rack(_)))
            {
                self.pending = None;
            }
            if self.learn_rack && !matches!(self.pending, Some(LearnTarget::Rack(_))) {
                ui.label(crate::settings::loc(
                    "Select a chain or pad mute or solo button.",
                ));
            }
            for &rack_learn::Mapping {
                track,
                target,
                binding: mut mapping,
                ..
            } in &self.rack_mappings
            {
                let label = target.label(session, track);
                ui.push_id(target, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(secondary(format!(
                            "{} → {label}",
                            gamepad::source_label(mapping.source)
                        )));
                        let invert =
                            ui.checkbox(&mut mapping.invert, crate::settings::loc("Invert"));
                        let remove = ui
                            .add(quiet_button(crate::settings::loc("Remove")))
                            .on_hover_text(format!("Remove mapping to {label}"))
                            .clicked();
                        if remove || invert.changed() {
                            self.song_mapping_edit = Some((
                                session.stamp(),
                                target.mapping((!remove).then_some(mapping)),
                            ));
                        }
                    });
                });
            }
        }
        if let Some(error) = self.learn_error {
            ui.label(
                RichText::new(error)
                    .size(12.0)
                    .color(crate::theme::role("Danger")),
            );
        }
        {
            let source = self.preferences.source.as_ref();
            let mut remove = None;
            egui::ScrollArea::vertical()
                .id_salt("midi-learn-bindings")
                .max_height(120.0)
                .show(ui, |ui| {
                    for (index, binding) in self.preferences.bindings.iter_mut().enumerate() {
                        if binding.visible(source, session)
                            && let Some(input) = binding.source_label()
                        {
                            ui.push_id(index, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let label = binding.label(session);
                                    ui.label(secondary(format!("{input} → {label}")));
                                    ui.add(
                                        egui::DragValue::new(&mut binding.range.min)
                                            .range(0.0..=1.0)
                                            .speed(0.01)
                                            .prefix("Min "),
                                    );
                                    ui.add(
                                        egui::DragValue::new(&mut binding.range.max)
                                            .range(0.0..=1.0)
                                            .speed(0.01)
                                            .prefix("Max "),
                                    );
                                    ui.checkbox(
                                        &mut binding.range.invert,
                                        crate::settings::loc("Invert"),
                                    );
                                    if ui
                                        .add(quiet_button(crate::settings::loc("Remove")))
                                        .on_hover_text(format!("Remove mapping to {label}"))
                                        .clicked()
                                    {
                                        remove = Some(index);
                                    }
                                });
                            });
                        }
                    }
                });
            if let Some(index) = remove {
                self.preferences.bindings.remove(index);
            }
        }
    }

    pub(super) fn session_mapping_ui(&mut self, ui: &mut Ui, session: Option<&ProjectSession>) {
        let Some(session) = session else { return };
        ui.add_enabled(
            self.learn_input_available(),
            egui::Checkbox::new(&mut self.learn_session, "Learn Session launch buttons"),
        );
        if !self.learn_session && matches!(self.pending, Some(LearnTarget::Session(_))) {
            self.pending = None;
        }
        if self.learn_session {
            ui.label(if matches!(self.pending, Some(LearnTarget::Session(_))) {
                "Move a controller or press a button."
            } else {
                "Select a launch button in the Session grid."
            });
        }
        for &(target, mut mapping) in &self.launch_mappings {
            let label = session_launch::label(session, target);
            ui.horizontal_wrapped(|ui| {
                ui.label(secondary(format!(
                    "{} → {label}",
                    gamepad::source_label(mapping.source)
                )));
                let min = ui.add(
                    egui::DragValue::new(&mut mapping.min)
                        .range(0.0..=1.0)
                        .prefix("Min "),
                );
                let max = ui.add(
                    egui::DragValue::new(&mut mapping.max)
                        .range(0.0..=1.0)
                        .prefix("Max "),
                );
                let invert = ui.checkbox(&mut mapping.invert, crate::settings::loc("Invert"));
                let remove = ui
                    .add(quiet_button(crate::settings::loc("Remove")))
                    .on_hover_text(format!("Remove mapping to {label}"))
                    .clicked();
                if remove || min.changed() || max.changed() || invert.changed() {
                    self.mapping_edit = Some((
                        session.stamp(),
                        Command::SetSessionLaunchMapping {
                            target,
                            mapping: (!remove).then_some(mapping),
                        },
                    ));
                }
            });
        }
    }

    pub(super) fn learn_target(&mut self, target: LearnTarget) {
        self.pending = Some(target);
        self.profile.clear_decoder();
        self.learn_error = None;
        if let Some(test) = &mut self.test {
            test.queued.clear();
        }
        self.cutoff = midi_host_time();
        self.learn_since = self.cutoff;
    }

    pub(super) fn script_learn_available(&self) -> bool {
        self.input.is_some()
            && self.test.is_none()
            && !self.listening_paused
            && self
                .script_learn
                .as_ref()
                .is_some_and(|learn| learn.lease.strong_count() != 0)
    }

    pub(super) fn rack_learn_mode(&self) -> Option<rack_learn::Mode> {
        if (self.learn_rack || self.learn_armed.is_some()) && self.learn_input_available() {
            return Some(rack_learn::Mode::Shared);
        }
        self.script_learn
            .as_ref()
            .filter(|_| self.script_learn_available())
            .map(|learn| rack_learn::Mode::Script(Arc::downgrade(&learn.arm)))
    }

    fn script_rack_pick(&self, timestamp: u64) -> Option<rack_learn::Pick> {
        self.script_learn
            .as_ref()
            .filter(|_| self.script_learn_available())?
            .pending
            .filter(|(_, since)| timestamp >= *since)
            .map(|(pick, _)| pick)
    }

    pub(super) fn gamepad_connected(&self) -> bool {
        self.gamepads.connected()
    }

    pub(super) fn learn_input_available(&self) -> bool {
        self.gamepads.connected()
            || (self.input.is_some() || self.test.is_some()) && !self.listening_paused
    }

    pub(super) fn has_gamepad_state(&self) -> bool {
        self.gamepads.has_input_state()
    }

    pub(super) fn gamepad_launch_active(&self, id: ndms_io::gamepad::PadId) -> bool {
        self.gamepads.launch_active(id)
    }

    pub(super) fn gamepad_frame(
        &mut self,
        poll: &ndms_io::gamepad::Poll,
        routing: gamepad::Routing<'_>,
        recording: &[LaunchTarget],
    ) -> (GamepadActivity, Edits) {
        self.sync_project(routing.session);
        let mut activity = GamepadActivity::default();
        let mut edits = self.gamepads.frame(
            poll,
            routing,
            routing.session.map(|session| session_launch::Routing {
                mappings: &self.launch_mappings,
                stamp: session.stamp(),
                editing: routing.editing,
                recording,
            }),
            gamepad::Learner {
                rack_mappings: &self.rack_mappings,
                preferences: &mut self.preferences,
                learn_in_song: self.song.learn && self.learn_armed != Some(LearnOrigin::Remote),
                song: &mut self.song,
                pending: &mut self.pending,
                error: &mut self.learn_error,
                since: self.learn_since,
            },
            &mut activity,
        );
        if let Some(action) = edits.transport.take() {
            let pressed_at = poll.sampled_at.unwrap_or_else(midi_host_time);
            self.profile_action.get_or_insert((action, pressed_at));
        }
        (activity, edits)
    }

    pub(super) fn drop_stale_tool_learn(&mut self, ctx: &Context) {
        if let Some(LearnTarget::Tool(pick)) = &self.pending
            && tool_learn::active(ctx).as_ref() != Some(pick)
        {
            self.pending = None;
        }
    }

    pub(super) fn disconnect(&mut self) {
        self.input = None;
        self.script_learn = None;
        self.verified_profile_port = None;
        self.close_profile_editor();
        self.input_head = None;
        self.song.revoke();
        self.song.learn = false;
        self.profile = Runtime::default();
        self.remote_pages = None;
        self.restore_owner_profile();
        self.surface.clear_gestures();
        self.stop_feedback();
        self.recent_feedback = SentFeedback::default();
        self.minilab_pair = false;
        self.minilab_movement = None;
        self.arm(None);
        self.activity.clear();
        self.held.clear();
        self.received = 0;
        self.last = None;
    }

    fn stop_feedback(&mut self) {
        self.surface_retrying = false;
        if let Some(mut feedback) = self.feedback.take() {
            self.recent_feedback = std::mem::take(&mut feedback.sent);
        }
    }

    fn sync_launchkey_mode(&mut self) {
        let source = self
            .preferences
            .source
            .as_ref()
            .map(|port| port.name.as_str());
        let active = |destination| {
            !self.listening_paused
                && source.is_some_and(|source| self.profile.launchkey_mode(source, destination))
        };
        if let Some(test) = &mut self.test {
            let result = test.launchkey.sync(source.is_some_and(active), |bytes| {
                append_reply(&mut test.reply, &bytes);
                Ok::<(), std::convert::Infallible>(())
            });
            match result {
                Ok(()) => {}
                Err(error) => match error {},
            }
        }
        if let Some(feedback) = &mut self.feedback {
            let mode = self.input.is_some()
                && self
                    .preferences
                    .destination
                    .as_ref()
                    .is_some_and(|port| active(&port.name));
            if let Err(error) = feedback
                .launchkey
                .sync(mode, |bytes| feedback.output.send_protocol(&bytes))
            {
                self.stop_feedback();
                self.error = Some(format!("MIDI feedback stopped: {error}"));
            }
        }
    }

    pub(super) fn project_saved(&mut self, session: &ProjectSession) {
        if self.project_stamp == Some(session.stamp()) {
            self.preferences.sync(Some(session), false);
        } else {
            self.sync_project(Some(session));
        }
        if !self.companion_input
            && let Err(error) = self.pages.project_saved(session)
        {
            self.error = Some(format!("Could not save controller pages. {error}"));
        }
    }

    pub(super) fn sync_project(&mut self, session: Option<&ProjectSession>) {
        let stamp = session.map(ProjectSession::stamp);
        if stamp == self.project_stamp {
            return;
        }
        let generation = |stamp: Stamp| stamp.generation;
        let changed_project = stamp.map(generation) != self.project_stamp.map(generation);
        if changed_project {
            self.script_learn = None;
            self.arm(None);
            self.learn_session = false;
            self.learn_rack = false;
            self.song_mapping_edit = None;
            self.selected_track = None;
            self.page_focus = None;
            if !self.companion_input {
                self.pages.open(session);
            }
            self.mapping_edit = None;
            self.launch_holds.clear();
            self.profile.reset();
            self.remote_pages = None;
            self.activity.clear();
            self.clear_profile_activity();
            if let Some(feedback) = &mut self.feedback {
                feedback.surface.invalidate();
            }
        }
        self.project_stamp = stamp;
        self.preferences.sync(session, changed_project);
        if self.song.sync(session, changed_project) {
            self.profile.clear_decoder();
            self.profile.reset_pickup();
            self.surface.reset_pickup();
        }
        self.rack_mappings = session.map(rack_learn::read).unwrap_or_default();
        self.launch_mappings = session
            .map(|session| session.launch_mappings().collect())
            .unwrap_or_default();
    }

    #[cfg(test)]
    pub fn poll(
        &mut self,
        ctx: &Context,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
        enabled: bool,
        incoming: &mut impl FnMut(bool, u8, u8, u8),
    ) -> Vec<Command> {
        self.poll_edits(
            ctx,
            (session, selected),
            (enabled, false),
            (None, None),
            incoming,
            None,
        )
        .0
        .into_iter()
        .map(|edit| edit.command)
        .collect()
    }

    pub(super) fn card_controls(&self, session: Option<&ProjectSession>) -> hosted::CardControls {
        let pending = match self.pending.as_ref() {
            Some(LearnTarget::Hosted(target, _)) => {
                session.and_then(|session| target.hosted(session))
            }
            _ => None,
        };
        hosted::CardControls {
            available: self.gamepads.connected()
                || self.preferences.source.is_some() && self.learn_input_available(),
            pending,
            error: self.learn_error,
        }
    }

    #[cfg(test)]
    pub(super) fn poll_with_hosted(
        &mut self,
        ctx: &Context,
        project: (Option<&ProjectSession>, Option<TrackId>),
        enabled: (bool, bool),
        surface: (Option<&hosted::Surfaces<'_>>, Option<hosted::Intent>),
        incoming: &mut impl FnMut(bool, u8, u8, u8),
        live: Option<(&[LaunchTarget], &mut usize)>,
    ) -> (
        Vec<Command>,
        Vec<hosted::Edit>,
        Vec<session_launch::Edge>,
        Vec<tool_learn::Trigger>,
    ) {
        let (controls, hosted, launches, tools) = self.poll_edits(
            ctx,
            project,
            enabled,
            surface,
            incoming,
            live.map(|(recording, budget)| (recording, budget, None)),
        );
        let commands = controls.into_iter().map(|edit| edit.command).collect();
        (commands, hosted, launches, tools)
    }

    pub(super) fn poll_edits(
        &mut self,
        ctx: &Context,
        (session, selected): (Option<&ProjectSession>, Option<TrackId>),
        (enabled, writing_parameters): (bool, bool),
        (surface, intent): (Option<&hosted::Surfaces<'_>>, Option<hosted::Intent>),
        incoming: &mut impl FnMut(bool, u8, u8, u8),
        live: Option<(&[LaunchTarget], &mut usize, Option<PeerPacket>)>,
    ) -> (
        Vec<ControlEdit>,
        Vec<hosted::Edit>,
        Vec<session_launch::Edge>,
        Vec<tool_learn::Trigger>,
    ) {
        let mut default_budget = PACKET_LIMIT;
        let (launch_input, budget, peer) = live.map_or(
            (None, &mut default_budget, None),
            |(recording, budget, peer)| (Some(recording), budget, peer),
        );
        self.sync_project(session);
        self.focus_pages(session);
        if !self.companion_input {
            self.selected_track = selected;
            self.handle_midi_card(ctx, session, enabled);
            if self.handle_controller_menu(ctx, session, enabled) {
                *budget = 0;
                ctx.request_repaint();
            }
        }
        if self.learn_armed == Some(LearnOrigin::Local)
            && (!enabled || self.profile_learning() || !self.learn_input_available())
        {
            self.arm(None);
        }
        let launch_input = launch_input.filter(|_| !self.companion_input);
        let tool_pick = launch_input.and_then(|_| tool_learn::take_pick(ctx));
        self.drop_stale_tool_learn(ctx);
        let launch_pick = launch_input.and_then(|_| session_launch::take_pick(ctx));
        let rack_pick = (!self.companion_input)
            .then(|| rack_learn::take_pick(ctx))
            .flatten();
        let cue_pick = (!self.companion_input)
            .then(|| super::cue_learn::take_pick(ctx))
            .flatten();
        let song_mapping_edit = self.song_mapping_edit.take().filter(|(stamp, _)| {
            enabled && session.is_some_and(|session| session.stamp() == *stamp)
        });
        if !enabled || self.profile_learning() {
            self.pending = None;
            self.script_learn = None;
        } else if (!self.listening_paused || self.gamepads.connected())
            && let Some(session) = session
        {
            if self.learn_input_available()
                && let Some(pick) = tool_pick
                && pick.stamp == session.stamp()
                && tool_learn::active(ctx).as_ref() == Some(&pick)
            {
                self.learn_target(LearnTarget::Tool(pick));
            }
            for surface in surface.iter().flat_map(|surfaces| surfaces.iter()) {
                self.preferences.observe_hosted(session, surface);
            }
            if let Some(LearnTarget::Hosted(target, name)) = self.pending.as_ref()
                && target
                    .hosted(session)
                    .and_then(|address| surface?.mapped_parameter(address, name))
                    .is_none()
            {
                self.pending = None;
                self.learn_error =
                    Some("The plug-in parameter is no longer available for MIDI Learn.");
            }
            if self.learn_input_available()
                && let Some(pick) = cue_pick
                && pick.stamp == session.stamp()
            {
                self.learn_target(match pick.target {
                    CuePick::Cue(track) => LearnTarget::Fixed(track, Parameter::Cue),
                    CuePick::CueLevel => LearnTarget::CueLevel,
                    CuePick::Transport(button) => LearnTarget::Transport(button),
                });
            }
            if self.learn_session
                && self.learn_input_available()
                && let Some(pick) = launch_pick
                && pick.stamp == session.stamp()
            {
                self.learn_target(LearnTarget::Session(pick));
            }
            match rack_pick {
                Some((pick, rack_learn::Mode::Shared))
                    if (self.learn_rack || self.learn_armed.is_some())
                        && self.learn_input_available() =>
                {
                    self.learn_target(LearnTarget::Rack(pick));
                }
                Some((pick, rack_learn::Mode::Script(arm))) if self.script_learn_available() => {
                    if let Some(learn) = &mut self.script_learn
                        && Weak::ptr_eq(&arm, &Arc::downgrade(&learn.arm))
                    {
                        learn.pending = Some((pick, midi_host_time()));
                    }
                }
                _ => {}
            }
            match intent {
                Some(hosted::Intent::Learn(address, name))
                    if self.card_controls(Some(session)).available =>
                {
                    if let Some(target) = device::Target::for_hosted(session, address)
                        && let Some(parameter) =
                            surface.and_then(|surface| surface.mapped_parameter(address, &name))
                    {
                        self.learn_target(LearnTarget::Hosted(target, parameter.name.clone()));
                    }
                }
                Some(hosted::Intent::Cancel(address))
                    if self.card_controls(Some(session)).pending == Some(address) =>
                {
                    self.pending = None;
                }
                _ => {}
            }
        }
        self.sync_surface_claim();
        self.sync_setup(Instant::now());
        self.sync_launchkey_mode();
        let capturing_profile = self.profile_learning();
        let protocol = self.profile.protocol();
        let song_input = !self.companion_input && self.test.is_none();
        let learn_in_song =
            song_input && self.song.learn && self.learn_armed != Some(LearnOrigin::Remote);
        let minilab_display = self.minilab_feedback_enabled();
        let enabled = enabled && !self.listening_paused;
        let mapping = enabled || (writing_parameters && !self.listening_paused);
        let launch_routing =
            session
                .zip(launch_input)
                .map(|(session, recording)| session_launch::Routing {
                    mappings: &self.launch_mappings,
                    stamp: session.stamp(),
                    editing: enabled,
                    recording: if self.listening_paused {
                        &[]
                    } else {
                        recording
                    },
                });
        let profile_actions =
            self.profile_actions_enabled && self.test.is_none() && !self.listening_paused;
        let tools_only =
            self.tools_enabled && !mapping && !self.listening_paused && !capturing_profile;
        let session = session.filter(|_| {
            mapping
                || profile_actions
                || tools_only
                || launch_routing.is_some_and(|route| !route.recording.is_empty())
        });
        let input_available = self.input.is_some() || self.test.is_some();
        let listening = session.is_some() && !self.listening_paused && input_available;
        if !listening || !self.was_enabled {
            self.cutoff = midi_host_time();
        }
        if !listening || (!mapping && !profile_actions) {
            self.profile.clear_decoder();
        }
        if !listening {
            self.surface.clear_gestures();
        } else if !mapping
            || self
                .feedback
                .as_ref()
                .is_some_and(|feedback| feedback.surface.timed_out(std::time::Instant::now()))
        {
            self.surface.cancel_touches();
        }
        self.was_enabled = listening;
        let auto_mixer = self.profile.auto_mixer(self.preferences.auto_mixer);
        let mut edits = Edits::default();
        edits.read_latches(ctx, session);
        if let Some((_, command)) = song_mapping_edit {
            *budget = 0;
            ctx.request_repaint();
            self.song.stage(command, &mut edits);
        }
        if let Some(routing) = launch_routing {
            if let Some((stamp, command)) = self.mapping_edit.take()
                && enabled
                && stamp == routing.stamp
            {
                edits.launch_mappings.push(command);
            }
            if !listening || capturing_profile {
                self.launch_holds
                    .release(routing, |_, _| true, &mut edits.launches);
            }
        }
        let page = pages::resolve(
            &self.pages.layout,
            self.page_focus.as_ref(),
            self.profile.surface_page,
            &self.device_knobs,
            self.remote_pages.as_deref(),
        );
        let mut disconnected = false;
        let mut drained = false;
        let mut reply = None;
        let source = self.preferences.source.clone();
        // Rack and Session edits become visible to routing only after this poll.
        let mut learned_source = None;
        // A gamepad press from this frame is dispatched before later packets.
        while *budget > 0 && self.profile_action.is_none() {
            if let Some(peer) = peer {
                match Self::peek_input(&mut self.input, &mut self.input_head) {
                    MidiInputPoll::Empty => {
                        drained = true;
                        break;
                    }
                    MidiInputPoll::Event(packet)
                        if (packet.host_time, self.companion_input)
                            > (peer.timestamp, peer.companion) =>
                    {
                        break;
                    }
                    _ => {}
                }
            }
            *budget -= 1;
            let polled = if let Some(test) = &mut self.test {
                test.queued
                    .pop_front()
                    .map(|packet| {
                        let word = u32::from_be_bytes([0x20, packet[0], packet[1], packet[2]]);
                        let timestamp = midi_host_time();
                        #[cfg(test)]
                        let timestamp = test.timestamp.unwrap_or(timestamp);
                        MidiInputPoll::Event(
                            MidiEvent::new(timestamp, &[word]).expect("one validated MIDI word"),
                        )
                    })
                    .unwrap_or(MidiInputPoll::Empty)
            } else if let Some(input) = &mut self.input {
                self.input_head.take().unwrap_or_else(|| input.poll())
            } else {
                break;
            };
            match polled {
                MidiInputPoll::Event(packet) => {
                    self.last = Some(packet);
                    self.received = self.received.saturating_add(1);
                    reply = self.identity_reader.read(&packet).or(reply);
                    let raw = Signal::decode(packet);
                    if let Some(editor) = &mut self.profile_editor {
                        if let Some(signal) = raw
                            && !self.listening_paused
                            && !self.recent_feedback.is_echo(signal, packet.host_time)
                            && !self.feedback.as_ref().is_some_and(|feedback| {
                                feedback.sent.is_echo(signal, packet.host_time)
                            })
                        {
                            match editor {
                                _ if capturing_profile => editor.capture(signal, packet.host_time),
                                ProfileEditor::Assignments(editor) if signal.learnable() => {
                                    editor.touch(signal.control);
                                }
                                _ => {}
                            }
                        }
                        if capturing_profile {
                            continue;
                        }
                    }
                    let script_rack = self.script_rack_pick(packet.host_time);
                    let signal = if let Some(protocol) = protocol {
                        let (decoded, mapped) = self.surface.decode(protocol, packet);
                        if decoded == Some(surface::Input::Alive) {
                            if !self.listening_paused {
                                if let Some(test) = &mut self.test {
                                    test.surface.receive_liveness();
                                } else if let Some(feedback) = &mut self.feedback {
                                    feedback.surface.receive_liveness();
                                }
                            }
                            continue;
                        }
                        if self.surface.echoed_fader(
                            decoded,
                            self.feedback.as_ref().map(|feedback| &feedback.surface),
                            packet.host_time,
                        ) {
                            continue;
                        }
                        if packet.host_time < self.cutoff {
                            self.surface.release_stale(decoded);
                        }
                        let explicit = |signal: Signal| {
                            session.zip(source.as_ref()).is_some_and(|(session, port)| {
                                song_input && self.song.claims(signal.control)
                                    || self
                                        .preferences
                                        .binding(port, signal.control, session)
                                        .is_some()
                                    || signal.control.launch_source().is_some_and(|control| {
                                        (!self.companion_input
                                            && rack_learn::claims(&self.rack_mappings, control))
                                            || launch_routing.is_some_and(|routing| {
                                                routing
                                                    .mappings
                                                    .iter()
                                                    .any(|(_, mapping)| mapping.source == control)
                                            })
                                    })
                            })
                        };
                        let raw_override = raw.filter(|signal| explicit(*signal));
                        if protocol == surface::Protocol::Hui
                            && let Some(raw) = raw_override.filter(|raw| {
                                raw.control.kind == Kind::Cc && raw.control.channel == 0
                            })
                        {
                            self.surface.discard_coarse(raw.control.number);
                        }
                        let script_rack = self.pending.is_none() && script_rack.is_some();
                        let learning = enabled && (self.pending.is_some() || script_rack);
                        let ordinary_midi_required = script_rack
                            || matches!(
                                self.pending,
                                Some(
                                    LearnTarget::Tool(_)
                                        | LearnTarget::Session(_)
                                        | LearnTarget::Rack(_)
                                )
                            );
                        if learning
                            && ordinary_midi_required
                            && mapped.is_some_and(|signal| {
                                signal.learnable() && signal.control.launch_source().is_none()
                            })
                        {
                            self.learn_error = Some(
                                "Rack, Session and tool assignments require a MIDI CC or note.",
                            );
                            continue;
                        }
                        let mapped = mapped
                            .filter(|signal| explicit(*signal) || (learning && signal.learnable()));
                        let signal = if learning {
                            mapped.or(raw_override)
                        } else {
                            raw_override.or(mapped)
                        };
                        if learning || signal.is_some() {
                            self.surface.release_overridden_button(decoded);
                        }
                        if let Some(signal) = signal {
                            Some(signal)
                        } else {
                            if !learning
                                && let (Some(session), Some(port), Some(decoded)) =
                                    (session, &source, decoded)
                                && input_available
                                && packet.host_time >= self.cutoff
                                && !(decoded.master_motion() && self.song.master_unbound())
                                && let Some(action) = self.surface.apply(
                                    decoded,
                                    packet.host_time,
                                    &mut self.profile,
                                    (session, selected, &self.surface_track_order),
                                    (enabled, mapping),
                                    self.feedback.as_mut().map(|feedback| &mut feedback.surface),
                                    &page,
                                    self.suppress_mirrored_faders,
                                    &mut edits,
                                    |target| {
                                        self.song.blocks_role(target, |track, parameter| {
                                            self.preferences.has_target(
                                                port, session, selected, track, parameter,
                                            )
                                        })
                                    },
                                )
                                && profile_actions
                                && !self.song.blocks_action(action)
                            {
                                self.profile_action = Some((action, packet.host_time));
                                break;
                            }
                            continue;
                        }
                    } else {
                        raw
                    };
                    let Some(signal) = signal else {
                        continue;
                    };
                    if self.last_test.is_some_and(|(control, value, sent)| {
                        signal.control == control
                            && signal.feedback_value() == value
                            && in_echo_window(sent, packet.host_time)
                    }) {
                        continue;
                    }
                    if self
                        .feedback
                        .as_ref()
                        .is_some_and(|feedback| feedback.sent.is_echo(signal, packet.host_time))
                        || self.recent_feedback.is_echo(signal, packet.host_time)
                    {
                        if signal.control.kind == Kind::Note && !signal.pressed() {
                            self.held.remove(&signal.control);
                        }
                        continue;
                    }
                    let was_pressed = if signal.pressed() {
                        !self.held.insert(signal.control)
                    } else {
                        self.held.remove(&signal.control)
                    };
                    if packet.host_time < self.cutoff {
                        if let Some(routing) = launch_routing {
                            self.launch_holds.release(
                                routing,
                                |key, invert| key == signal.control && signal.pressed() == invert,
                                &mut edits.launches,
                            );
                        }
                        continue;
                    }
                    if (enabled || tools_only) && signal.control.launch_source().is_some() {
                        incoming(
                            signal.control.kind == Kind::Note,
                            signal.control.channel,
                            signal.control.number,
                            signal.feedback_value(),
                        );
                        // MidiLearnService.cs:277: scripts receive releases, but discovery ignores note-off.
                        if signal.learnable() {
                            let seen = self.activity.entry(signal.control).or_default();
                            *seen = (
                                signal.feedback_value(),
                                seen.1.saturating_add(1),
                                packet.host_time,
                            );
                            if self.activity.len() > 256 {
                                self.activity.clear();
                            }
                        }
                    }
                    if let (Some(session), Some(port)) = (session, &source) {
                        let target = if enabled && signal.learnable() {
                            self.pending.take().or_else(|| {
                                let pick = script_rack?;
                                self.script_learn.as_mut()?.pending = None;
                                Some(LearnTarget::Rack(pick))
                            })
                        } else {
                            None
                        };
                        let captured = target.is_some();
                        if let Some(target) = target {
                            if matches!(target, LearnTarget::Rack(_) | LearnTarget::Session(_)) {
                                learned_source = Some(signal.control);
                            }
                            self.profile.discard_extended_packet(signal.control);
                            let result = match target {
                                LearnTarget::Rack(pick) => signal.control.launch_source()
                                    .ok_or("This surface event cannot be assigned to a rack button.")
                                    .and_then(|source| pick.bind(session, source))
                                    .map(|command| edits.song_mappings.push(command)),
                                LearnTarget::Session(learn) if launch_input.is_some() => {
                                    signal.control.launch_source()
                                        .ok_or("This surface event cannot be assigned to a Session launch.")
                                        .and_then(|source| session_launch::learn_command(learn, LaunchMapping::new(source), session))
                                        .map(|command| edits.launch_mappings.push(command))
                                }
                                LearnTarget::Fixed(..) | LearnTarget::Device(_) | LearnTarget::Hosted(..) | LearnTarget::Master | LearnTarget::CueLevel | LearnTarget::Transport(_) if learn_in_song => {
                                    learned_source = Some(signal.control);
                                    signal.control.launch_source()
                                        .ok_or("Use a MIDI CC or note to learn into a song.")
                                        .and_then(|source| self.song.learn(session, source, target, surface))
                                        .map(|command| edits.song_mappings.push(command))
                                }
                                _ => self.preferences.bind(
                                    port.clone(),
                                    signal.control,
                                    target,
                                    session,
                                    surface,
                                ),
                            };
                            self.learn_error = result.err();
                        }
                        let matched = launch_routing
                            .zip(signal.control.launch_source())
                            .is_some_and(|(routing, launch_source)| {
                                let velocity = if signal.control.kind == Kind::Note {
                                    (signal.value * f64::from(u16::MAX)).round() as u16
                                } else {
                                    u16::MAX
                                };
                                self.launch_holds.edge(
                                    routing,
                                    (
                                        signal.control,
                                        crate::playback::MappedSource::Midi,
                                        launch_source,
                                    ),
                                    (was_pressed, signal.pressed()),
                                    velocity,
                                    captured,
                                    &mut edits.launches,
                                )
                            });
                        // A pinned pad can still end the slot that is recording.
                        let launching =
                            launch_routing.is_some_and(|route| !route.recording.is_empty());
                        if (mapping || profile_actions || launching) && !captured {
                            let explicit = self
                                .preferences
                                .binding(port, signal.control, session)
                                .is_some();
                            let rack_matched = !self.companion_input
                                && signal.control.launch_source().is_some_and(|source| {
                                    if mapping {
                                        rack_learn::apply(
                                            &self.rack_mappings,
                                            source,
                                            (was_pressed, signal.pressed()),
                                            &mut edits,
                                        )
                                    } else {
                                        rack_learn::claims(&self.rack_mappings, source)
                                    }
                                });
                            let song_matched = song_input && self.song.claims(signal.control);
                            if matched || rack_matched || explicit || song_matched {
                                self.profile.discard_extended_packet(signal.control);
                            }
                            let explicit = explicit || song_matched;
                            if learned_source == Some(signal.control)
                                || (matched || rack_matched) && !explicit
                            {
                                continue;
                            }
                            let edges = (was_pressed, signal.pressed());
                            let transport = song_input
                                .then_some(signal.control.launch_source())
                                .flatten()
                                .and_then(|source| self.song.transport(source, edges))
                                .or_else(|| {
                                    let source = Source::Midi(port, signal.control);
                                    self.preferences.transport(source, edges, session)
                                })
                                .filter(|action| {
                                    profile_actions
                                        && (enabled || action.available_while_recording())
                                });
                            if protocol.is_none() && self.profile.active.is_some() && !explicit {
                                let Some(profile_input) =
                                    self.profile.decode(signal, was_pressed, |control| {
                                        learned_source == Some(control)
                                            || song_input && self.song.claims(control)
                                            || self
                                                .preferences
                                                .binding(port, control, session)
                                                .is_some()
                                            || control.launch_source().is_some_and(|source| {
                                                (!self.companion_input
                                                    && rack_learn::claims(
                                                        &self.rack_mappings,
                                                        source,
                                                    ))
                                                    || launch_routing.is_some_and(|routing| {
                                                        routing.mappings.iter().any(
                                                            |(_, mapping)| mapping.source == source,
                                                        )
                                                    })
                                            })
                                    })
                                else {
                                    continue;
                                };
                                if song_input
                                    && let Some(target) =
                                        self.song.pin(&self.profile, profile_input.address)
                                {
                                    if let Some(action) = self.song.apply_pin(
                                        target,
                                        profile_input,
                                        &mut self.profile,
                                        (session, &mut edits),
                                        mapping,
                                        launch_routing,
                                    ) && (enabled || action.available_while_recording())
                                        && profile_actions
                                    {
                                        self.profile_action = Some((action, packet.host_time));
                                        break;
                                    }
                                    continue;
                                }
                                if profile_actions
                                    && let Some(action) = profile_input.action()
                                    && !self.song.blocks_action(action)
                                    && (enabled || action.available_while_recording())
                                {
                                    self.profile_action = Some((action, packet.host_time));
                                    break;
                                }
                                if mapping {
                                    let target = if let Some(knob) = self
                                        .profile
                                        .device_knob(profile_input)
                                        .and_then(|index| page.get(index))
                                        && let Some(key) = knob.key()
                                    {
                                        let requested = knob
                                            .current(&edits)
                                            .and_then(|current| {
                                                self.profile.knob_position(
                                                    profile_input,
                                                    key,
                                                    current,
                                                )
                                            })
                                            .map(|position| {
                                                let normalized =
                                                    knob.move_absolute(position, &mut edits);
                                                self.profile
                                                    .pickup_readback(profile_input, normalized);
                                                normalized
                                            });
                                        minilab_display.then(|| match key {
                                            super::profiles::Target::Hosted(address) => {
                                                minilab::Movement::Hosted {
                                                    address,
                                                    name: knob.name().into(),
                                                    before: knob.normalized_at(None),
                                                    requested,
                                                }
                                            }
                                            _ => minilab::Movement::Knob(key, knob.name().into()),
                                        })
                                    } else {
                                        self.profile
                                            .apply(profile_input, session, &mut edits, |target| {
                                                self.song.blocks_role(target, |track, parameter| {
                                                    self.preferences.has_target(
                                                        port, session, selected, track, parameter,
                                                    )
                                                })
                                            })
                                            .map(minilab::Movement::Mixer)
                                    };
                                    if minilab_display && let Some(target) = target {
                                        self.minilab_movement = Some(target);
                                    }
                                }
                            } else if mapping {
                                if !explicit
                                    && auto_mixer
                                    && let Some(track) = selected
                                    && let Some(param) = signal.control.auto_parameter()
                                    && self.song.track_unbound(track, param)
                                {
                                    continue;
                                }
                                let target = self.preferences.apply(
                                    port,
                                    signal,
                                    session,
                                    selected,
                                    was_pressed,
                                    auto_mixer,
                                    surface,
                                    song_input.then_some(&self.song.routes),
                                    &mut edits,
                                );
                                if minilab_display && let Some(target) = target {
                                    self.minilab_movement = Some(target);
                                }
                            }
                            if let Some(action) = transport {
                                self.profile_action = Some((action, packet.host_time));
                                break;
                            }
                        } else if tools_only && !captured {
                            self.preferences.apply_tools(
                                port,
                                signal,
                                session,
                                was_pressed,
                                &mut edits,
                            );
                        }
                    }
                }
                MidiInputPoll::Empty => {
                    drained = true;
                    break;
                }
                MidiInputPoll::Disconnected => {
                    disconnected = true;
                    self.error = Some(
                        "MIDI input disconnected. Refresh devices before reconnecting.".into(),
                    );
                    break;
                }
                MidiInputPoll::Overrun => {
                    self.profile.clear_decoder();
                    if let Some(editor) = &mut self.profile_editor {
                        editor.interrupt_capture();
                    }
                    if let Some(routing) = launch_routing {
                        self.launch_holds
                            .release(routing, |_, _| true, &mut edits.launches);
                    }
                    self.held.clear();
                    self.surface.clear_gestures();
                    if let Some(feedback) = &mut self.feedback {
                        feedback.surface.invalidate();
                    }
                    self.last = None;
                    self.pending = None;
                    if let Some(learn) = &mut self.script_learn {
                        learn.pending = None;
                    }
                    self.error = Some("MIDI input fell behind. Some packets were dropped.".into());
                    break;
                }
            }
        }
        if disconnected && let Some(routing) = launch_routing {
            self.launch_holds
                .release(routing, |_, _| true, &mut edits.launches);
        }
        let hosted: Vec<_> = std::mem::take(&mut edits.hosted).into_values().collect();
        let launches = std::mem::take(&mut edits.launches);
        let tools = std::mem::take(&mut edits.tools);
        let mut commands = edits.control_edits(session, self.companion_input);
        if self.test.is_some() {
            for edit in &mut commands {
                edit.gesture = None;
            }
        }
        let idle = !disconnected
            && self.profile_action.is_none()
            && commands.is_empty()
            && hosted.is_empty()
            && launches.is_empty()
            && tools.is_empty();
        let claims_default_feedback = |session: &ProjectSession, port: &Port, control: Control| {
            !self.companion_input
                && control
                    .launch_source()
                    .is_some_and(|source| rack_learn::claims(&self.rack_mappings, source))
                && self.preferences.binding(port, control, session).is_none()
        };
        let lamps = profile_actions && self.profile.has_lamps();
        let feedback_error = if idle
            && protocol.is_none()
            && !minilab_display
            && !capturing_profile
            && (enabled || lamps)
            && (self.feedback.is_some() || self.test.is_some())
            && let Some(source) = &self.preferences.source
        {
            let values = session.map_or_else(BTreeMap::new, |session| {
                let reserved = |control: Control| {
                    claims_default_feedback(session, source, control)
                        || launch_routing.is_some_and(|routing| {
                            routing
                                .mappings
                                .iter()
                                .any(|(_, entry)| Some(entry.source) == control.launch_source())
                        })
                };
                let claimed = |control| {
                    self.preferences.binding(source, control, session).is_some()
                        || song_input && self.song.claims(control)
                        || reserved(control)
                };
                let mut values = BTreeMap::new();
                if enabled {
                    values = self.preferences.feedback(
                        source,
                        session,
                        selected,
                        auto_mixer,
                        surface,
                        song_input.then_some(&self.song.routes),
                    );
                    values.retain(|&control, _| !reserved(control));
                    self.profile.value_feedback(
                        session,
                        &page,
                        claimed,
                        |address| {
                            song_input
                                .then(|| self.song.feedback(&self.profile, address, session))
                                .flatten()
                        },
                        |target| {
                            self.song.blocks_role(target, |track, parameter| {
                                self.preferences
                                    .has_target(source, session, selected, track, parameter)
                            })
                        },
                        &mut values,
                    );
                }
                if lamps {
                    self.profile
                        .transport_feedback(session, self.transport, claimed, &mut values);
                }
                values
            });
            if let Some(test) = &mut self.test {
                test.sent
                    .send(values, |packet| {
                        let [_, status, control, value] = packet.words()[0].to_be_bytes();
                        append_reply(&mut test.reply, &[status, control, value]);
                        Ok(())
                    })
                    .err()
            } else {
                self.feedback.as_mut().and_then(|feedback| {
                    let send = |packet| feedback.output.send(packet);
                    if enabled {
                        feedback.sent.send(values, send).err()
                    } else {
                        // Recording can suspend editing. Only change transport lamps,
                        // without clearing learned LEDs or moving a motor.
                        feedback.sent.send_changes(&values, send).err()
                    }
                })
            }
        } else {
            None
        };
        if drained && let Some(editor) = &mut self.profile_editor {
            editor.finish_capture();
        }
        self.sync_profile_learning(capturing_profile);
        if let Some(error) = feedback_error {
            self.stop_feedback();
            self.error = Some(format!("MIDI feedback stopped: {error}"));
        }
        if let Some(reply) = reply {
            self.identify(reply);
        }
        if disconnected {
            self.disconnect();
        }
        if self.input.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        (commands, hosted, launches, tools)
    }
}

#[derive(Default)]
pub(super) struct TestPort {
    pub queued: VecDeque<[u8; 3]>,
    #[cfg(test)]
    pub timestamp: Option<u64>,
    pub reply: Vec<u8>,
    surface: surface::Feedback,
    sent: SentFeedback,
    launchkey: LaunchkeyMode,
    handshake: handshake::Handshake,
}

/// ControllerTools.cs:80-88 reads up to 64 KiB that a test port was sent.
fn append_reply(reply: &mut Vec<u8>, bytes: &[u8]) {
    if reply.len() + bytes.len() <= 64 * 1024 {
        reply.extend_from_slice(bytes);
    }
}

struct Feedback {
    output: FeedbackOutput,
    sent: SentFeedback,
    launchkey: LaunchkeyMode,
    handshake: handshake::Handshake,
    surface: surface::Feedback,
    minilab: minilab::Feedback,
}

impl Feedback {
    fn new(output: FeedbackOutput) -> Self {
        Self {
            output,
            sent: SentFeedback::default(),
            launchkey: LaunchkeyMode::default(),
            handshake: handshake::Handshake::default(),
            surface: surface::Feedback::default(),
            minilab: minilab::Feedback::default(),
        }
    }

    fn release_minilab(&mut self) {
        self.minilab.release(|bytes| {
            let _ = self.output.send_protocol(bytes);
        });
    }

    fn release_surface(&mut self) {
        self.surface.release(|bytes| {
            let _ = self.output.send_protocol(bytes);
        });
    }
}

impl Drop for Feedback {
    fn drop(&mut self) {
        self.release_surface();
        self.release_minilab();
        let _ = self
            .launchkey
            .sync(false, |bytes| self.output.send_protocol(&bytes));
        let _ = self
            .handshake
            .sync(None, |bytes| self.output.send_protocol(bytes));
    }
}

enum FeedbackOutput {
    Hardware(MidiOutput),
    #[cfg(test)]
    Synthetic(TestOutput),
}

impl FeedbackOutput {
    fn is_present(&self) -> bool {
        match self {
            Self::Hardware(output) => output.is_present(),
            #[cfg(test)]
            Self::Synthetic(output) => output.present,
        }
    }

    fn send(&mut self, event: MidiEvent) -> Result<(), ndms_io::IoError> {
        match self {
            Self::Hardware(output) => output.send(event),
            #[cfg(test)]
            Self::Synthetic(output) => output.send(&event.words()[0].to_be_bytes()[1..]),
        }
    }

    fn send_protocol(&mut self, bytes: &[u8]) -> Result<(), ndms_io::IoError> {
        match self {
            Self::Hardware(output) => surface::send(output, bytes),
            #[cfg(test)]
            Self::Synthetic(output) => output.send(bytes),
        }
    }
}

#[cfg(test)]
struct TestOutput {
    present: bool,
    fail_at: Option<usize>,
    packets: Vec<Vec<u8>>,
    /// Hears what is sent while the output closes.
    copy: Option<std::sync::mpsc::Sender<Vec<u8>>>,
}

#[cfg(test)]
impl TestOutput {
    fn send(&mut self, bytes: &[u8]) -> Result<(), ndms_io::IoError> {
        if !self.present {
            return Err(ndms_io::IoError::MidiPortUnavailable(2));
        }
        if self.fail_at == Some(self.packets.len()) {
            self.fail_at = None;
            return Err(ndms_io::IoError::PortableMidiBackend {
                operation: "send",
                detail: "synthetic transient failure".into(),
            });
        }
        self.packets.push(bytes.to_vec());
        if let Some(copy) = &self.copy {
            let _ = copy.send(bytes.to_vec());
        }
        Ok(())
    }
}

#[derive(Default)]
struct LaunchkeyMode(bool);

impl LaunchkeyMode {
    fn sync<E>(
        &mut self,
        active: bool,
        mut send: impl FnMut([u8; 3]) -> Result<(), E>,
    ) -> Result<(), E> {
        if self.0 != active {
            // DAW enter/exit and Device pot mode are fixed by the Launchkey MK3 profile.
            send([0x9f, 0x0c, if active { 0x7f } else { 0 }])?;
            self.0 = active;
            if active {
                send([0xbf, 0x09, 0x02])?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct SentFeedback(BTreeMap<Control, (u16, u64)>);

fn in_echo_window(sent: u64, received: u64) -> bool {
    received >= sent && midi_host_delta_frames(sent, received, 1_000).is_ok_and(|ms| ms <= 100)
}

impl SentFeedback {
    fn is_echo(&self, signal: Signal, received: u64) -> bool {
        self.0.get(&signal.control).is_some_and(|(value, sent)| {
            *value == u16::from(signal.feedback_value()) && in_echo_window(*sent, received)
        })
    }

    fn send(
        &mut self,
        mut values: BTreeMap<Control, u16>,
        send: impl FnMut(MidiEvent) -> Result<(), ndms_io::IoError>,
    ) -> Result<(), ndms_io::IoError> {
        for (control, (value, _)) in &self.0 {
            if control.kind == Kind::Note && *value != 0 {
                values.entry(*control).or_insert(0);
            }
        }
        self.send_changes(&values, send)?;
        let now = midi_host_time();
        self.0.retain(|control, (_, sent)| {
            values.contains_key(control) || in_echo_window(*sent, now)
        });
        Ok(())
    }

    fn send_changes(
        &mut self,
        values: &BTreeMap<Control, u16>,
        mut send: impl FnMut(MidiEvent) -> Result<(), ndms_io::IoError>,
    ) -> Result<(), ndms_io::IoError> {
        for (control, &value) in values {
            if self.0.get(control).is_some_and(|(old, _)| value == *old) {
                continue;
            }
            let now = midi_host_time();
            let word = if control.kind == Kind::PitchBend {
                Some(u32::from_be_bytes([
                    0x20,
                    0xE0 | control.channel,
                    (value & 127) as u8,
                    (value >> 7) as u8,
                ]))
            } else {
                u8::try_from(value).ok().and_then(|v| control.word(v))
            };
            if let Some(word) = word {
                send(MidiEvent::new(0, &[word])?)?;
                self.0.insert(*control, (value, now));
            }
        }
        Ok(())
    }
}

impl RemotePages {
    fn matches(&self, knobs: &[surface::DeviceKnob]) -> bool {
        matches!(knobs.first(), Some(surface::DeviceKnob::Local { device, .. }) if *device == self.device)
    }
}

fn knob_page<'a>(
    page: usize,
    knobs: &'a [surface::DeviceKnob],
    layout: Option<&RemotePages>,
) -> Cow<'a, [surface::DeviceKnob]> {
    if let Some(layout) = layout.filter(|layout| layout.matches(knobs)) {
        // A missing control must never shift a different parameter under a physical knob.
        let controls = layout.pages.get(page).into_iter().flatten().map_while(|parameter| {
            let Some(parameter) = parameter else {
                return Some(surface::DeviceKnob::Empty);
            };
            knobs.iter().find(|knob| matches!(knob, surface::DeviceKnob::Local { index, .. } if index == parameter)).cloned()
        }).collect();
        return Cow::Owned(controls);
    }
    let page = page.min(knobs.len().div_ceil(8).saturating_sub(1));
    Cow::Borrowed(&knobs[page * 8..(page * 8 + 8).min(knobs.len())])
}

pub(super) fn unique_profile_port(source: &Port, devices: &[MidiPortInfo]) -> bool {
    let mut candidates = devices
        .iter()
        .filter(|port| port.id == source.id || port.name == source.name);
    candidates
        .next()
        .is_some_and(|port| port.id == source.id && port.name == source.name)
        && candidates.next().is_none()
}

fn available(selected: &Option<Port>, devices: &[MidiPortInfo]) -> bool {
    devices.iter().any(|port| {
        selected
            .as_ref()
            .is_some_and(|selected| selected.id == port.id && selected.name == port.name)
    })
}

fn port(ui: &mut Ui, label: &str, selection: &mut Option<Port>, devices: &[MidiPortInfo]) -> bool {
    ui.label(secondary(label));
    let prior = selection.clone();
    let name = match selection.as_ref() {
        Some(port) if available(selection, devices) => port.name.clone(),
        Some(port) => format!("{} (unavailable)", port.name),
        None => "Select port".into(),
    };
    egui::ComboBox::from_id_salt(("midi-port", label))
        .selected_text(name)
        .width(174.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(selection, None, crate::settings::loc("No port"));
            for port in devices {
                ui.selectable_value(selection, Some(Port::from(port)), &port.name);
            }
        });
    *selection != prior
}

#[cfg(test)]
mod tests {
    use super::*;

    mod cue_learn;
    mod device_learn;
    mod feedback;
    mod gamepad_learn;
    mod handshake;
    mod hosted_learn;
    #[cfg(target_os = "linux")]
    mod hosted_live;
    mod port_profiles;
    mod rack_learn;
    mod song;
    mod tool_learn;

    #[test]
    fn f1055_partial_launchkey_init_releases_entered_mode() {
        let mut mode = LaunchkeyMode::default();
        let mut packets = Vec::new();
        assert_eq!(
            mode.sync(true, |bytes| {
                packets.push(bytes);
                if bytes[0] == 0xbf {
                    Err("mode select failed")
                } else {
                    Ok(())
                }
            }),
            Err("mode select failed")
        );
        mode.sync(false, |bytes| {
            packets.push(bytes);
            Ok::<(), ()>(())
        })
        .unwrap();
        assert_eq!(
            packets,
            [[0x9f, 0x0c, 0x7f], [0xbf, 0x09, 0x02], [0x9f, 0x0c, 0]]
        );
    }

    #[derive(Default)]
    struct Storage(BTreeMap<String, String>);

    impl eframe::Storage for Storage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }

        fn flush(&mut self) {}
    }

    #[test]
    fn f1055_hui_launch_learn_explains_composite_events_and_accepts_standard_midi() {
        let session = ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(
                    serde_json::json!({"formatVersion":39,"sceneCount":1,"tracks":[{"type":0}]}),
                )
                .unwrap(),
        );
        let mut controller = Controller::default();
        controller.preferences.source = Some(Port {
            id: 7,
            name: "Synthetic HUI".into(),
        });
        controller.rematch_profile(&Catalog::default());
        controller.sync_project(Some(&session));
        let launch = LaunchTarget::Scene(0);
        controller.learn_target(LearnTarget::Session(session_launch::Learn {
            stamp: session.stamp(),
            target: launch,
        }));
        let poll = |controller: &mut Controller, packets: &[[u8; 3]]| {
            controller.queue_physical_for_test(&session, packets);
            controller
                .poll_with_hosted(
                    &Context::default(),
                    (Some(&session), session.track_id(0)),
                    (true, false),
                    (None, None),
                    &mut |_, _, _, _| {},
                    Some((&[], &mut packets.len())),
                )
                .0
        };
        assert!(poll(&mut controller, &[[0xb0, 0x0f, 6], [0xb0, 0x2f, 0x42]]).is_empty());
        assert!(controller.pending.is_some());
        assert_eq!(
            controller.learn_error,
            Some("Rack, Session and tool assignments require a MIDI CC or note.")
        );
        assert!(matches!(
            poll(&mut controller, &[[0x90, 60, 127]]).as_slice(),
            [Command::SetSessionLaunchMapping {
                mapping: Some(_),
                ..
            }],
        ));
        assert!(controller.pending.is_none());
        assert!(controller.learn_error.is_none());
    }

    #[test]
    fn f1055_stale_surface_release_closes_the_held_fader_without_moving_it() {
        use ndms_session::AutomationTarget;
        let session = ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(
                    serde_json::json!({"formatVersion":39,"tracks":[{"type":0,"volume":0.75}]}),
                )
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let target = AutomationTarget::Volume { track };
        let mut controller = Controller::default();
        controller.preferences.source = Some(Port {
            id: 7,
            name: "Synthetic MCU".into(),
        });
        controller.rematch_profile(&Catalog::default());
        controller.surface_track_order = vec![track];
        controller.queue_physical_for_test(&session, &[[0x90, 104, 127]]);
        let ctx = Context::default();
        controller.poll_with_hosted(
            &ctx,
            (Some(&session), Some(track)),
            (true, false),
            (None, None),
            &mut |_, _, _, _| {},
            Some((&[], &mut 1)),
        );
        assert!(controller.surface.active_touch(target));
        let input = Subscription::queued_for_test([
            MidiEvent::new(1, &[0x20e0_7f7f]).unwrap(),
            MidiEvent::new(2, &[0x2080_6800]).unwrap(),
        ]);
        controller.input = Some(input);
        controller.advance_cutoff();
        let edits = controller
            .poll_with_hosted(
                &ctx,
                (Some(&session), Some(track)),
                (true, false),
                (None, None),
                &mut |_, _, _, _| {},
                Some((&[], &mut 2)),
            )
            .0;
        assert!(edits.is_empty());
        assert!(!controller.surface.active_touch(target));
    }

    #[test]
    fn f1055_local_surface_claim_follows_profile_and_pause() {
        use crate::midi_inputs::Delivery;
        let mut controller = Controller::default();
        controller.preferences.source = Some(Port {
            id: 4,
            name: "Synthetic MCU".into(),
        });
        let input = Subscription::synthetic_for_test();
        let mut performance = input.musical_peer_for_test();
        controller.input = Some(input);
        let catalog = Catalog::default();
        controller.rematch_profile(&catalog);
        assert!(matches!(
            performance.poll_musical(),
            Delivery::SurfaceClaimed(_)
        ));
        let packet = MidiEvent::new(midi_host_time(), &[0x2090_5e7f]).unwrap();
        controller
            .input
            .as_ref()
            .unwrap()
            .queue_packet_for_test(packet);
        assert_eq!(
            performance.poll_musical(),
            Delivery::Midi(MidiInputPoll::Empty)
        );
        assert_eq!(
            controller.input.as_mut().unwrap().poll(),
            MidiInputPoll::Event(packet)
        );

        controller.listening_paused = true;
        controller.sync_surface_claim();
        let packet = MidiEvent::new(midi_host_time().saturating_add(1), &[0x2090_3c7f]).unwrap();
        controller
            .input
            .as_ref()
            .unwrap()
            .queue_packet_for_test(packet);
        assert_eq!(
            performance.poll_musical(),
            Delivery::Midi(MidiInputPoll::Event(packet))
        );
    }

    #[test]
    fn f1055_owner_protocol_persists_without_opening_ports() {
        let mut controller = Controller::default();
        controller.preferences.source = Some(source());
        let mut storage = Storage::default();
        controller.save(&mut storage);
        eframe::set_value(
            &mut storage,
            PROFILE_KEY,
            &OwnerProfile {
                source: controller.preferences.source.clone(),
                choice: Some("hui".into()),
                pickup: Some(true),
                ..Default::default()
            },
        );
        let mut restored = Controller::load(Some(&storage));
        let catalog = Catalog::default();
        restored.rematch_profile(&catalog);
        assert_eq!(restored.profile.protocol(), Some(surface::Protocol::Hui));
        assert!(restored.profile.pickup_enabled());
        assert!(!restored.input_connected());
        assert!(!restored.surface_feedback_enabled());
        restored.preferences.source = Some(Port {
            id: 2,
            name: "Another port".into(),
        });
        restored.disconnect();
        restored.rematch_profile(&catalog);
        assert_eq!(restored.profile.protocol(), None);
    }

    fn source() -> Port {
        Port {
            id: 1,
            name: "Synthetic controller".into(),
        }
    }

    fn session(path: &std::path::Path, name: &str) -> ProjectSession {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(
            path.join("project.json"),
            serde_json::json!({
                "formatVersion": 39,
                "tracks": [{ "type": 0, "name": name }],
                "transport": {"bpm": 120},
            })
            .to_string(),
        )
        .unwrap();
        ProjectSession::new(ndms_project::ProjectDocument::open(path).unwrap())
    }

    fn decode(words: &[u32]) -> Signal {
        Signal::decode(MidiEvent::new(1, words).unwrap()).unwrap()
    }

    #[test]
    fn test_packet_encodes_the_selected_channel_and_cc() {
        let test = |channel| Control {
            kind: Kind::Cc,
            channel,
            number: 119,
        };
        assert_eq!(test(0).word(1), Some(0x20B0_7701));
        assert_eq!(test(15).word(127), Some(0x20BF_777F));
    }

    #[test]
    fn learned_control_takes_priority_over_automatic_mixer_assignment() {
        let temp = tempfile::tempdir().unwrap();
        let mut session = session(temp.path(), "Audio");
        let track = session.track_id(0).unwrap();
        let control = decode(&[0x20B0_077F]);
        let mut preferences = Preferences {
            auto_mixer: true,
            ..Preferences::default()
        };
        let port = source();
        let mut edits = Edits::default();
        preferences.apply(
            &port,
            control,
            &session,
            Some(track),
            false,
            preferences.auto_mixer,
            None,
            None,
            &mut edits,
        );
        assert_eq!(edits.commands(), [Command::SetVolume { track, value: 1.5 }]);

        preferences
            .bind(
                port.clone(),
                control.control,
                LearnTarget::Selected(Parameter::Pan),
                &session,
                None,
            )
            .unwrap();
        let mut edits = Edits::default();
        preferences.apply(
            &port,
            control,
            &session,
            Some(track),
            false,
            preferences.auto_mixer,
            None,
            None,
            &mut edits,
        );
        let commands = edits.commands();
        assert_eq!(commands, [Command::SetPan { track, value: 1.0 }]);
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            preferences.feedback(&port, &session, Some(track), true, None, None),
            BTreeMap::from([(control.control, 127)]),
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            preferences.feedback(&port, &session, Some(track), true, None, None)[&control.control],
            64
        );
    }

    #[test]
    fn note_release_and_repeat_do_not_toggle_the_mapped_button() {
        let temp = tempfile::tempdir().unwrap();
        let session = session(temp.path(), "Audio");
        let track = session.track_id(0).unwrap();
        let press = decode(&[0x4090_3400, 0xFFFF_0000]);
        let release = decode(&[0x2090_3400]);
        assert!(press.pressed());
        assert!(!release.learnable());
        assert_eq!(press.control, release.control);
        assert_eq!(decode(&[0x40B0_0700, 0x8000_0000]).feedback_value(), 64);
        assert!(Signal::decode(MidiEvent::new(1, &[0x20B0_0780]).unwrap()).is_none());
        assert!(Signal::decode(MidiEvent::new(1, &[0x20B0_787F]).unwrap()).is_none());
        let port = source();
        let mut preferences = Preferences::default();
        preferences
            .bind(
                port.clone(),
                press.control,
                LearnTarget::Fixed(track, Parameter::Mute),
                &session,
                None,
            )
            .unwrap();

        let mut edits = Edits::default();
        preferences.apply(
            &port,
            press,
            &session,
            None,
            false,
            preferences.auto_mixer,
            None,
            None,
            &mut edits,
        );
        preferences.apply(
            &port,
            press,
            &session,
            None,
            true,
            preferences.auto_mixer,
            None,
            None,
            &mut edits,
        );
        preferences.apply(
            &port,
            release,
            &session,
            None,
            true,
            preferences.auto_mixer,
            None,
            None,
            &mut edits,
        );
        assert_eq!(edits.commands(), [Command::SetMute { track, value: true }]);
    }

    #[test]
    fn f1022_controller_packet_precedes_stop_and_stale_packets_cannot_override_the_take() {
        use crate::{Action, Desktop, Workspace};

        let root = tempfile::tempdir().unwrap();
        let doc = session(&root.path().join("input.nota"), "Test")
            .document()
            .clone();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        app.show_welcome = false;
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let controller = &mut app.midi_monitor.controller;
        controller.sync_project(Some(session));
        controller.test = Some(TestPort::default());
        controller.preferences.source = Some(source());
        controller
            .preferences
            .bind(
                source(),
                decode(&[0x20B2_097F]).control,
                LearnTarget::Fixed(track, Parameter::Gain),
                session,
                None,
            )
            .unwrap();
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        app.poll_midi_controller(&ctx);
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let delayed = app.midi_monitor.controller.cutoff;
        app.midi_monitor
            .controller
            .test
            .as_mut()
            .unwrap()
            .queued
            .push_back([0xb2, 9, 127]);
        let _ = ctx.run(Default::default(), |ctx| {
            app.finish_frame_input(ctx, false);
            assert!(app.parameter_recording_pending());
            app.dispatch(Action::Stop, ctx);
        });
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"][0]["points"][1],
            serde_json::json!({"beat":2.0,"value":1.5})
        );
        let port = app.midi_monitor.controller.test.as_mut().unwrap();
        port.timestamp = Some(delayed);
        port.queued.push_back([0xb2, 9, 0]);
        app.poll_midi_controller(&ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        assert!(!session.has_automation_overrides());
        app.dispatch(Action::Undo, &ctx);
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    }

    #[test]
    fn f1055_ordered_keylab_record_keeps_later_packets_and_drops_stale_controls() {
        use crate::record::{RecordingState, parameters::read_latches};
        use ndms_session::AutomationTarget;

        let (mut app, ctx) = crate::midi_monitor::keylab_for_test(serde_json::json!({
            "formatVersion": 39, "transport": {"bpm": 120},
            "tracks": [
                {"type": 0, "volume": 0.0},
                {"type": 0, "volume": 0.0, "armed": true, "recordInput": -1}
            ]
        }));
        let directory = tempfile::tempdir().unwrap();
        app.recording = RecordingState::with_recovery_root(Some(directory.path()));
        let session = &app.workspace.as_ref().unwrap().session;
        let first = session.track_id(0).unwrap();
        let before = session.stamp();
        app.playback.connect_recording_test_clock(session);
        let controller = &mut app.midi_monitor.controller;
        controller.queue_physical_for_test(session, &[]);
        let timestamp = midi_host_time();
        controller.input = Some(Subscription::queued_for_test([
            MidiEvent::new(timestamp + 1, &[0x20b0_167f]).unwrap(),
            MidiEvent::new(timestamp, &[0x20b0_6a7f]).unwrap(),
            MidiEvent::new(timestamp + 2, &[0x20b0_697f]).unwrap(),
        ]));
        app.poll_midi_controller(&ctx);

        assert!(app.recording.arrangement_captures_parameters());
        assert!(app.parameter_recording_pending());
        app.publish_parameter_latches(&ctx);
        assert_eq!(
            read_latches(&ctx, before),
            [(AutomationTarget::Volume { track: first }, 1.5)]
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), before);
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.0);
        assert_eq!(session.document().manifest()["tracks"][1]["volume"], 0.0);
        drop(app);
    }

    #[test]
    fn f1022_arrangement_record_reads_mapped_midi_knobs_but_blocks_mute() {
        check_recorded_controls(false);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn f1022_arrangement_record_reads_mapped_gamepad_pan_with_midi_gain() {
        check_recorded_controls(true);
    }

    fn check_recorded_controls(use_gamepad: bool) {
        use crate::{
            Action, Desktop, Workspace,
            record::{
                RecordingAction, RecordingState,
                stepped::{SteppedClock, host_time},
            },
        };
        use ndms_io::gamepad::{AXES, STICK_AXES, Sample};

        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let doc = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "transport":{"bpm":120}, "tracks":[
                    {"type":0, "volume":1.0},
                    {"type":0, "armed":true, "recordInput":-1}
                ]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        app.recording = RecordingState::with_recovery_root(Some(temp.path()));
        app.show_welcome = false;
        app.settings.current.gamepad_enabled = use_gamepad;
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let before = session.stamp();
        let original = ndms_session::ProjectSession::new(session.document().clone());
        let controller = &mut app.midi_monitor.controller;
        controller.sync_project(Some(session));
        controller.test = Some(TestPort::default());
        controller.preferences.source = Some(source());
        for (word, parameter) in [
            (0x20B2_097F, Parameter::Gain),
            (0x2092_0A7F, Parameter::Mute),
        ] {
            controller
                .preferences
                .bind(
                    source(),
                    decode(&[word]).control,
                    LearnTarget::Fixed(track, parameter),
                    session,
                    None,
                )
                .unwrap();
        }
        if use_gamepad {
            controller
                .preferences
                .bind_gamepad(
                    gamepad::PadControl::Axis(STICK_AXES as u8),
                    LearnTarget::Fixed(track, Parameter::Pan),
                    session,
                    None,
                )
                .unwrap();
        } else {
            controller
                .preferences
                .bind(
                    source(),
                    decode(&[0x20B2_0A7F]).control,
                    LearnTarget::Fixed(track, Parameter::Pan),
                    session,
                    None,
                )
                .unwrap();
        }
        let mut clock = SteppedClock::connect(&mut app);
        app.poll_midi_controller(&ctx);
        app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
        clock.run_until(&mut app, "a recorded parameter position", |app| {
            app.recording_tick(&ctx);
            app.recording.arrangement_parameter_position().is_some()
        });
        let journal = app.recording.active_take_journal().unwrap().to_owned();
        app.midi_monitor
            .controller
            .test
            .as_mut()
            .unwrap()
            .queued
            .push_back([0x92, 10, 127]);
        app.poll_midi_controller(&ctx);
        assert!(!app.parameter_recording_pending());
        app.midi_monitor
            .controller
            .test
            .as_mut()
            .unwrap()
            .queued
            .push_back([0xb2, 9, 127]);
        app.poll_midi_controller(&ctx);
        assert!(app.parameter_recording_pending());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
        if use_gamepad {
            for (frame, value) in [(0, 0.0), (1, 1.0)] {
                let mut axes = [0.0; AXES];
                axes[STICK_AXES] = value;
                app.playback.sample_gamepads(
                    &[Sample {
                        token: 1,
                        name: c"Synthetic controller",
                        buttons: [false; 12],
                        axes,
                    }],
                    host_time() + frame,
                );
                let _ = ctx.run(Default::default(), |ctx| app.typing_input(ctx));
            }
        } else {
            app.midi_monitor
                .controller
                .test
                .as_mut()
                .unwrap()
                .queued
                .push_back([0xb2, 10, 127]);
            app.poll_midi_controller(&ctx);
        }
        clock.run_until(&mut app, "beat 0.04", |app| {
            app.recording_tick(&ctx);
            app.recording.arrangement_parameter_position().unwrap().1 >= 0.04
        });
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        clock.run_until(&mut app, "the finished take", |app| {
            app.recording_tick(&ctx);
            !app.recording.capturing()
        });
        let session = &app.workspace.as_ref().unwrap().session;
        let recording = ndms_recording::recover(&journal).unwrap();
        let (candidate, _) = recording
            .prepare_for_adoption(&original, original.stamp())
            .unwrap();
        assert!(session.is_dirty());
        assert_eq!(session.document().manifest(), candidate.manifest());
        let row = &candidate.manifest()["tracks"][0];
        assert_eq!(row["volume"], 1.5);
        assert_eq!(
            row["automation"][0]["points"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["value"],
            1.5
        );
        assert_eq!(row["pan"], 1.0);
        assert_eq!(row["automation"].as_array().unwrap().len(), 2);
        assert!(row.get("mute").is_none());
        assert_eq!(
            candidate.manifest()["tracks"][1]["audioClips"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn fixed_bindings_reopen_with_new_track_ids_and_skip_missing_tracks() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("one.nota");
        let original = session(&path, "Audio");
        let old_track = original.track_id(0).unwrap();
        let signal = decode(&[0x20B2_097F]);
        let port = source();
        let mut controller = Controller::default();
        controller.preferences.source = Some(port.clone());
        controller
            .preferences
            .bind(
                port.clone(),
                signal.control,
                LearnTarget::Fixed(old_track, Parameter::Gain),
                &original,
                None,
            )
            .unwrap();
        let mut storage = Storage::default();
        controller.save(&mut storage);

        let mut reopened = session(&path, "Audio");
        let new_track = reopened.track_id(0).unwrap();
        assert_ne!(old_track, new_track);
        let mut loaded = Controller::load(Some(&storage));
        assert!(loaded.input.is_none() && loaded.feedback.is_none());
        let commands = |controller: &mut Controller, session: &ProjectSession| {
            controller.sync_project(Some(session));
            let mut edits = Edits::default();
            controller.preferences.apply(
                &port,
                signal,
                session,
                None,
                false,
                controller.preferences.auto_mixer,
                None,
                None,
                &mut edits,
            );
            edits.commands()
        };
        assert!(
            commands(
                &mut loaded,
                &session(&temp.path().join("two.nota"), "Audio")
            )
            .is_empty()
        );
        assert_eq!(
            commands(&mut loaded, &reopened),
            [Command::SetVolume {
                track: new_track,
                value: 1.5
            }]
        );
        reopened
            .apply(
                reopened.stamp(),
                &[Command::DeleteTrack { track: new_track }],
            )
            .unwrap();
        assert!(commands(&mut loaded, &reopened).is_empty());
        reopened.undo(reopened.stamp()).unwrap();
        assert_eq!(
            commands(&mut loaded, &reopened),
            [Command::SetVolume {
                track: new_track,
                value: 1.5
            }]
        );
        assert!(commands(&mut loaded, &session(&path, "Different track")).is_empty());

        storage.0.insert(STORAGE_KEY.into(), "invalid RON".into());
        assert!(
            Controller::load(Some(&storage))
                .preferences
                .bindings
                .is_empty()
        );
    }

    #[test]
    fn feedback_retries_failed_values_sends_changes_once_and_clears_removed_leds() {
        let note = decode(&[0x2091_347F]).control;
        let desired = || BTreeMap::from([(note, 127)]);
        let mut sent = SentFeedback::default();
        assert!(
            sent.send(desired(), |_| Err(ndms_io::IoError::InvalidMidiEvent))
                .is_err()
        );
        assert!(sent.0.is_empty());
        let mut packets = Vec::new();
        let mut record = |packet: MidiEvent| {
            packets.push(packet);
            Ok(())
        };
        sent.send(desired(), &mut record).unwrap();
        sent.send(desired(), &mut record).unwrap();
        let signal = decode(&[0x2091_347F]);
        assert!(sent.is_echo(signal, sent.0[&note].1));
        assert!(!sent.is_echo(signal, sent.0[&note].1 - 1));
        sent.send(BTreeMap::new(), &mut record).unwrap();
        sent.send(BTreeMap::new(), &mut record).unwrap();
        assert_eq!(
            packets
                .iter()
                .map(|packet| packet.words()[0])
                .collect::<Vec<_>>(),
            [0x2091_347F, 0x2091_3400],
        );
    }
}
