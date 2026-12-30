// SPDX-License-Identifier: AGPL-3.0-only
// Format and matching adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.
// Bundled profiles are adapted from Nota ea4778c2, src/managed/Nota.App/Controllers/Profiles.

use crate::settings::loc;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ndms_custom::ProgramDigest;
use ndms_io::MidiIdentity;
use serde_json::{Value, json};

use super::mapping::{Control, Kind, Port};
use super::surface::Protocol;

mod arturia;
mod classifier;
mod command_picker;
mod editor;
mod feedback;
mod functions;
mod handshake;
mod high_resolution;
pub(super) use high_resolution::Address;
mod runtime;
mod wizard;
pub(super) use arturia::{MINILAB_MAIN, MINILAB_MCU, minilab_main_output, paired_minilab};
pub(super) use editor::{Editor, Overrides};
pub(super) use feedback::Transport;
pub(super) use handshake::Setup;
pub(super) use runtime::{Pickup, ProfileInput, Runtime, Target};
pub(super) use wizard::Wizard;

pub(super) const MIXER_ID: &str = "midi-mixer";
pub(super) const MIXER_NAME: &str = "MIDI Mixer";
const LAUNCHKEY_ID: &str = "novation.launchkey-mk3";
const MAX_FILES: usize = 16;
const MAX_DIRECTORY_ENTRIES: usize = 256;
const MAX_BYTES: u64 = 64 * 1024;
const MAX_CONTROLS: usize = 128;
const MAX_PATTERNS: usize = 16;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Mode {
    #[default]
    Device,
    Volume,
    Pan,
    Send(u8),
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::midi_monitor) enum Role {
    Fader(usize),
    Knob(usize),
    MasterFader,
    Bank(isize),
    Mode(Mode),
    CycleSends,
    Action(ProfileAction),
    Pair(functions::Pair),
    Free,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProfileAction {
    Play,
    Stop,
    Record,
    Loop,
    Bar(i8),
    Track(i8),
    SurfaceChannel(i8),
    SelectStrip(ndms_session::TrackId),
    ArmStrip(ndms_session::TrackId),
    MuteStrip(ndms_session::TrackId),
    SoloStrip(ndms_session::TrackId),
    TouchFader(ndms_session::AutomationTarget, usize),
    ReleaseFader(ndms_session::AutomationTarget),
    Jog(i16),
    ToggleSlot,
    Undo,
    Redo,
    Metronome,
    TapTempo,
    Tempo(i8),
    Device(i8),
    Page(i8),
    Scene(i8),
    SessionTrack(i8),
    LaunchScene,
    StopTrack,
    StopAll,
    Save,
    Palette(crate::settings::Shortcut),
    Steps(functions::Pair, i8),
}

impl ProfileAction {
    /// Commands that stay available while a take is open. The rest would edit or replace it.
    pub(crate) fn available_while_recording(self) -> bool {
        // The palette refuses its own commands one by one.
        matches!(
            self,
            Self::Stop
                | Self::Record
                | Self::ToggleSlot
                | Self::TapTempo
                | Self::Tempo(_)
                | Self::Steps(functions::Pair::Tempo, _)
                | Self::Palette(_)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoder {
    Absolute,
    Twos,
    SignBit,
    Offset,
    OffsetDirection,
}

#[derive(Clone, Copy)]
struct Declaration {
    role: Role,
    encoder: Encoder,
    pad: bool,
}

impl Declaration {
    /// Whether a target can be pinned to this control. Pads, relative encoders and controls
    /// that send more than one message are not offered (ControllerService.cs:283-291).
    fn pinnable(self, address: Address) -> bool {
        !self.pad && self.encoder == Encoder::Absolute && matches!(address, Address::Plain(_))
    }
}

#[derive(Clone)]
struct PortPattern {
    text: String,
    start: bool,
    end: bool,
}

impl PortPattern {
    fn parse(pattern: &str) -> Option<Self> {
        let start = pattern.starts_with('^');
        let text = pattern.strip_prefix('^').unwrap_or(pattern);
        let end = text.ends_with('$');
        let text = text.strip_suffix('$').unwrap_or(text);
        // shortcut: only literal names and anchors, extend when a bounded regex engine is approved
        if text.is_empty()
            || text.len() > 128
            || !text
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b" -_:".contains(&ch))
        {
            return None;
        }
        Some(Self {
            text: text.to_ascii_lowercase(),
            start,
            end,
        })
    }

    fn matches(&self, name: &str) -> bool {
        match (self.start, self.end) {
            (true, true) => name == self.text,
            (true, false) => name.starts_with(&self.text),
            (false, true) => name.ends_with(&self.text),
            (false, false) => name.contains(&self.text),
        }
    }
}

#[derive(Clone)]
struct ProfileKey {
    location: String,
    definition: String,
}

#[derive(Clone)]
pub(super) struct Profile {
    pub id: String,
    pub name: String,
    pub protocol: Option<Protocol>,
    source: String,
    user: bool,
    pickup: bool,
    identity: Option<handshake::IdentityMatch>,
    pub setup: Setup,
    /// The port carries only controls, so nothing on it plays a note.
    pub claims_port: bool,
    patterns: Vec<PortPattern>,
    controls: BTreeMap<Control, Declaration>,
    extended: BTreeMap<Address, Declaration>,
    original_controls: Option<BTreeMap<Address, Declaration>>,
    hardware: feedback::Hardware,
    assignment_key: Option<ProfileKey>,
    learned_port: Option<Port>,
}

impl Profile {
    pub fn pinnable_controls(&self) -> impl Iterator<Item = Address> + '_ {
        self.assignments()
            .filter(|(address, declaration)| {
                self.protocol.is_none() && declaration.pinnable(*address)
            })
            .map(|(address, _)| address)
    }

    /// The profile speaks for the whole port or changes the device's own mode.
    pub fn takes_over_device(&self) -> bool {
        self.protocol.is_some() || self.claims_port || !self.setup.is_empty()
    }

    pub fn has_editable_assignments(&self) -> bool {
        self.protocol.is_none()
            && (self.original_controls.is_some()
                || !self.controls.is_empty()
                || !self.extended.is_empty())
    }

    fn assignments(&self) -> impl Iterator<Item = (Address, Declaration)> + '_ {
        self.controls
            .iter()
            .map(|(&control, &declaration)| (control.into(), declaration))
            .chain(
                self.extended
                    .iter()
                    .map(|(&address, &declaration)| (address, declaration)),
            )
    }

    pub fn available_on(&self, port: Option<&Port>) -> bool {
        self.learned_port
            .as_ref()
            .is_none_or(|learned| Some(learned) == port)
    }

    fn matches(&self, lowercase_name: &str) -> bool {
        match self.id.as_str() {
            arturia::MINILAB_MCU => return arturia::is_minilab_mcu(lowercase_name),
            arturia::KEYLAB_MCU => return arturia::is_keylab_mcu(lowercase_name),
            _ => {}
        }
        self.patterns
            .iter()
            .any(|pattern| pattern.matches(lowercase_name))
            || self.protocol.is_some_and(|protocol| {
                let has_word = |word| {
                    lowercase_name
                        .split(|c: char| !c.is_ascii_alphanumeric())
                        .any(|token| token == word)
                };
                if has_word("mcu") && has_word("hui") {
                    return false;
                }
                match protocol {
                    Protocol::Mcu => {
                        has_word("mcu")
                            || lowercase_name.starts_with("x-touch") && !has_word("mini")
                            || lowercase_name.starts_with("icon ") && !has_word("hui")
                    }
                    Protocol::Hui => has_word("hui"),
                }
            })
    }
}

#[derive(Default)]
pub(super) struct ProfileFiles {
    revision: u64,
    files: Vec<SelectedFile>,
    managed: Vec<(PathBuf, Vec<u8>)>,
    managed_warnings: Vec<String>,
    selection_warnings: Vec<String>,
    learned: Vec<String>,
}

const LEARNED_PROFILE_KEY: &str = "midi-controller-learned-profiles";

impl ProfileFiles {
    pub fn load_learned(storage: Option<&dyn eframe::Storage>) -> Self {
        let learned = storage
            .and_then(|storage| eframe::get_value::<Vec<String>>(storage, LEARNED_PROFILE_KEY))
            .filter(|profiles| profiles.len() <= MAX_FILES)
            .unwrap_or_default();
        Self {
            learned,
            ..Self::default()
        }
    }

    pub fn save_learned(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, LEARNED_PROFILE_KEY, &self.learned);
    }

    pub fn select(&mut self, mut paths: Vec<PathBuf>) {
        self.revision = self.revision.wrapping_add(1);
        self.files.clear();
        self.selection_warnings.clear();
        paths.sort_by(|a, b| a.file_name().cmp(&b.file_name()).then_with(|| a.cmp(b)));
        paths.dedup();
        if paths.len() > MAX_FILES {
            self.selection_warnings
                .push(format!("Choose at most {MAX_FILES} profile files."));
            return;
        }
        for path in paths {
            match SelectedFile::new(&path) {
                Ok(file) => self.files.push(file),
                Err(error) => self
                    .selection_warnings
                    .push(format!("{}: {error}", file_label(&path))),
            }
        }
    }

    pub fn reload_managed(&mut self, folder: &Path) {
        self.managed.clear();
        self.managed_warnings.clear();
        let files = match managed_files(folder) {
            Ok(files) => files,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => {
                self.managed_warnings
                    .push(if error.kind() == io::ErrorKind::InvalidData {
                        format!("Controller folder exceeds {MAX_FILES} profiles or {MAX_DIRECTORY_ENTRIES} entries.")
                    } else {
                        "Controller folder could not be read.".into()
                    });
                return;
            }
        };
        for file in files {
            let label = file_label(Path::new(&file.name));
            match file.read() {
                Ok(bytes) => self.managed.push((file.path, bytes)),
                Err(error) => self.managed_warnings.push(format!("{label}: {error}")),
            }
        }
    }

    pub fn count(&self) -> usize {
        self.files.len()
    }

    pub fn scope(&self) -> Option<u64> {
        (!self.files.is_empty()).then_some(self.revision)
    }
}

struct SelectedFile {
    name: OsString,
    #[cfg(unix)]
    parent: Arc<std::os::fd::OwnedFd>,
    path: PathBuf,
    #[cfg(windows)]
    managed_parent: Option<Arc<Vec<File>>>,
    #[cfg(unix)]
    managed: bool,
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| {
            name.to_string_lossy()
                .chars()
                .take(128)
                .filter(|ch| !ch.is_control())
                .collect()
        })
        .unwrap_or_else(|| "Profile".into())
}

fn profile_name(name: &OsStr) -> bool {
    let label = name.to_string_lossy();
    Path::new(name)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        && !label.eq_ignore_ascii_case("pages.json")
        && !label.eq_ignore_ascii_case("overrides.json")
}

fn bounded_names(names: impl Iterator<Item = io::Result<OsString>>) -> io::Result<Vec<OsString>> {
    let mut found = Vec::new();
    for (index, name) in names.enumerate() {
        let name = name?;
        if index == MAX_DIRECTORY_ENTRIES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if profile_name(&name) {
            if found.len() == MAX_FILES {
                return Err(io::ErrorKind::InvalidData.into());
            }
            found.push(name);
        }
    }
    found.sort_unstable();
    Ok(found)
}

#[cfg(unix)]
fn managed_files(path: &Path) -> io::Result<Vec<SelectedFile>> {
    use rustix::fs::{Dir, Mode, OFlags, open, openat};
    use std::{os::unix::ffi::OsStrExt, path::Component};

    let path = std::path::absolute(path)?;
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut folder = open("/", flags, Mode::empty())?;
    for (depth, part) in parts.enumerate() {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if depth >= 64 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        folder = openat(&folder, name, flags, Mode::empty())?;
    }
    let parent = Arc::new(folder);
    let names = bounded_names(
        Dir::read_from(parent.as_ref())?.filter_map(|entry| match entry {
            Ok(entry) => {
                let name = entry.file_name().to_bytes();
                (!matches!(name, b"." | b"..")).then(|| Ok(OsStr::from_bytes(name).to_owned()))
            }
            Err(error) => Some(Err(error.into())),
        }),
    )?;
    Ok(names
        .into_iter()
        .map(|name| SelectedFile {
            path: path.join(&name),
            name,
            parent: Arc::clone(&parent),
            managed: true,
        })
        .collect())
}

#[cfg(windows)]
fn managed_files(path: &Path) -> io::Result<Vec<SelectedFile>> {
    let path = std::path::absolute(path)?;
    let handles = Arc::new(ndms_project::windows_files::lock_directory(&path, false)?);
    let names =
        bounded_names(std::fs::read_dir(&path)?.map(|entry| entry.map(|entry| entry.file_name())))?;
    Ok(names
        .into_iter()
        .map(|name| SelectedFile {
            path: path.join(&name),
            name,
            managed_parent: Some(Arc::clone(&handles)),
        })
        .collect())
}

impl SelectedFile {
    fn new(path: &Path) -> Result<Self, &'static str> {
        let name = path
            .file_name()
            .filter(|_| path.is_absolute())
            .map(std::ffi::OsStr::to_os_string)
            .ok_or("Choose a JSON profile file.")?;
        if !profile_name(&name) {
            return Err("Expected a controller profile JSON file.");
        }
        #[cfg(unix)]
        let parent = {
            use rustix::fs::{Mode, OFlags, open};
            open(
                path.parent().ok_or("Choose a JSON profile file.")?,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| "Profile folder is unavailable.")?
        };
        Ok(Self {
            name,
            #[cfg(unix)]
            parent: Arc::new(parent),
            path: path.to_owned(),
            #[cfg(windows)]
            managed_parent: None,
            #[cfg(unix)]
            managed: false,
        })
    }

    fn open(&self) -> io::Result<File> {
        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statat};
            if self.managed {
                let metadata = statat(
                    self.parent.as_ref(),
                    self.name.as_os_str(),
                    AtFlags::SYMLINK_NOFOLLOW,
                )?;
                if FileType::from_raw_mode(metadata.st_mode) != FileType::RegularFile {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
            }
            openat(
                self.parent.as_ref(),
                self.name.as_os_str(),
                OFlags::RDONLY
                    | OFlags::NOFOLLOW
                    | OFlags::NONBLOCK
                    | OFlags::NOCTTY
                    | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map(File::from)
            .map_err(Into::into)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            if let Some(handles) = &self.managed_parent {
                let parent = handles.last().ok_or(io::ErrorKind::InvalidInput)?;
                return ndms_project::windows_files::open_dependency(parent, Path::new(&self.name));
            }
            if !std::fs::symlink_metadata(&self.path)?.is_file() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            File::options()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&self.path)
        }
    }

    fn read(&self) -> Result<Vec<u8>, &'static str> {
        let file = self.open().map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => "Profile file is missing.",
            _ => "Profile file could not be opened as a regular file.",
        })?;
        let metadata = file
            .metadata()
            .map_err(|_| "Cannot inspect profile file.")?;
        if !metadata.is_file() {
            return Err("Expected a regular file.");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if self.managed && metadata.nlink() != 1 {
                return Err("Expected a profile file without hard links.");
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err("Expected a regular file.");
            }
        }
        if metadata.len() > MAX_BYTES {
            return Err("Profile exceeds 64 KiB.");
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot read profile file.")?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Profile exceeds 64 KiB.");
        }
        Ok(bytes)
    }
}

pub(super) struct Catalog {
    profiles: Vec<Arc<Profile>>,
    pub warnings: Vec<String>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self::load(&ProfileFiles::default())
    }
}

impl Catalog {
    pub fn load(files: &ProfileFiles) -> Self {
        let mut catalog = Self {
            profiles: Vec::new(),
            warnings: files
                .managed_warnings
                .iter()
                .chain(&files.selection_warnings)
                .cloned()
                .collect(),
        };
        for (path, bytes) in &files.managed {
            let key = ProgramDigest::of(path.as_os_str().as_encoded_bytes());
            catalog.add(
                bytes,
                &file_label(path),
                true,
                format!("managed:{key}"),
                false,
            );
        }
        for file in &files.files {
            let label = file_label(Path::new(&file.name));
            match file.read() {
                Ok(bytes) => {
                    let key = ProgramDigest::of(file.path.as_os_str().as_encoded_bytes());
                    catalog.add(&bytes, &label, true, format!("selected:{key}"), false);
                }
                Err(error) => catalog.warnings.push(format!("{label}: {error}")),
            }
        }
        for (label, bytes) in [
            (
                "behringer.x-touch-mini.json",
                include_bytes!("profiles/behringer.x-touch-mini.json").as_slice(),
            ),
            (
                "arturia.minilab-3.json",
                include_bytes!("profiles/arturia.minilab-3.json").as_slice(),
            ),
            (
                "arturia.keylab-essential-61-mk3-daw.json",
                include_bytes!("profiles/arturia.keylab-essential-61-mk3-daw.json").as_slice(),
            ),
            (
                "novation.launchkey-mk3.json",
                include_bytes!("profiles/novation.launchkey-mk3.json").as_slice(),
            ),
        ] {
            catalog.add(bytes, label, false, format!("shipped:{label}"), false);
        }
        for (id, name, protocol, pickup, patterns) in [
            (
                arturia::MINILAB_MCU,
                "Arturia MiniLab 3 (MCU)",
                Protocol::Mcu,
                true,
                &[][..],
            ),
            (
                arturia::KEYLAB_MCU,
                "Arturia KeyLab Essential 61 mk3 (MCU)",
                Protocol::Mcu,
                true,
                &[][..],
            ),
            (
                "generic.mackie-control",
                "Mackie Control",
                Protocol::Mcu,
                false,
                &["mackie control", "platform m"][..],
            ),
            ("hui", "HUI", Protocol::Hui, false, &[][..]),
        ] {
            catalog.profiles.push(Arc::new(Profile {
                id: id.into(),
                name: name.into(),
                protocol: Some(protocol),
                source: "Nota ea4778c2 Mackie Control and HUI protocol codecs".into(),
                user: false,
                pickup,
                identity: None,
                setup: Setup::default(),
                claims_port: false,
                patterns: patterns
                    .iter()
                    .filter_map(|pattern| PortPattern::parse(pattern))
                    .collect(),
                controls: BTreeMap::new(),
                extended: BTreeMap::new(),
                original_controls: None,
                hardware: feedback::Hardware::default(),
                assignment_key: None,
                learned_port: None,
            }));
        }
        for profile in &files.learned {
            if profile.len() as u64 > MAX_BYTES {
                catalog
                    .warnings
                    .push("Skipped oversized learned profile.".into());
                continue;
            }
            let key = ProgramDigest::of(profile.as_bytes());
            catalog.add(
                profile.as_bytes(),
                "Learned profile",
                true,
                format!("learned:{key}"),
                true,
            );
        }
        catalog
    }

    fn add(&mut self, bytes: &[u8], label: &str, user: bool, location: String, learned: bool) {
        let mut warn = |warning: &str| self.warnings.push(format!("{label}: {warning}"));
        let profile = match parse(bytes, user, location, learned, &mut warn) {
            Ok(profile) => profile,
            Err(error) => return warn(error),
        };
        if self
            .profiles
            .iter()
            .any(|existing| existing.id == profile.id)
        {
            if user {
                warn("Duplicate profile ID.");
            }
            return;
        }
        self.profiles.push(Arc::new(profile));
    }

    pub fn apply_assignments(&mut self, overrides: &Overrides) {
        for profile in &mut self.profiles {
            if let Err(error) = overrides.apply(Arc::make_mut(profile)) {
                self.warnings.push(format!("{}: {error}", profile.id));
            }
        }
    }

    pub fn explicit(&self, id: &str) -> Option<&Arc<Profile>> {
        let id = if id == "mcu" {
            "generic.mackie-control"
        } else {
            id
        };
        self.profiles.iter().find(|profile| profile.id == id)
    }

    pub fn matched(&self, name: &str) -> Option<&Arc<Profile>> {
        self.identified(name, None)
    }

    /// The best profile for a port. The user's own come first, then a device that answered with
    /// the identity a profile names, then the port name. A later profile must be better to win.
    pub fn identified(&self, name: &str, reply: Option<&MidiIdentity>) -> Option<&Arc<Profile>> {
        let name = name.to_ascii_lowercase();
        let score = |profile: &Profile| {
            let named = profile.matches(&name);
            let specificity = profile
                .identity
                .as_ref()
                .filter(|_| named || profile.patterns.is_empty())
                .filter(|identity| reply.is_some_and(|reply| identity.matches(reply)))
                .map(|identity| identity.specificity());
            (named || specificity.is_some()).then_some((profile.user, specificity))
        };
        self.profiles
            .iter()
            .filter(|profile| profile.learned_port.is_none())
            .filter_map(|profile| Some((score(profile)?, profile)))
            .reduce(|best, next| if next.0 > best.0 { next } else { best })
            .map(|(_, profile)| profile)
    }

    pub fn matched_port(&self, port: &Port) -> Option<&Arc<Profile>> {
        self.matched(&port.name).or_else(|| self.learned(port))
    }

    fn learned(&self, port: &Port) -> Option<&Arc<Profile>> {
        self.profiles
            .iter()
            .find(|profile| profile.learned_port.as_ref() == Some(port))
    }

    pub fn show_assignment(
        &self,
        ui: &mut eframe::egui::Ui,
        runtime: &mut Runtime,
        port: Option<&Port>,
    ) {
        ui.horizontal_wrapped(|ui| {
            let active = runtime.active.as_ref().map(|profile| profile.name.as_str());
            let label = match runtime.choice.as_deref() {
                None => active.map_or_else(|| "Auto".into(), |name| format!("Auto · {name}")),
                Some("none") => "Plain MIDI".into(),
                Some(MIXER_ID) => MIXER_NAME.into(),
                Some(_) => active.unwrap_or("Profile unavailable").into(),
            };
            eframe::egui::ComboBox::from_id_salt("controller-profile")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut runtime.choice, None, loc("Auto"));
                    ui.selectable_value(
                        &mut runtime.choice,
                        Some("none".into()),
                        loc("Plain MIDI"),
                    );
                    ui.selectable_value(&mut runtime.choice, Some(MIXER_ID.into()), MIXER_NAME);
                    for profile in self
                        .profiles
                        .iter()
                        .filter(|profile| profile.available_on(port))
                    {
                        ui.selectable_value(
                            &mut runtime.choice,
                            Some(profile.id.clone()),
                            &profile.name,
                        );
                    }
                });
            runtime.show_knob_mode(ui);
            if runtime.active.is_some() {
                let mut pickup = runtime.pickup_enabled();
                if ui
                    .checkbox(&mut pickup, "Fader pickup")
                    .on_hover_text(loc(
                        "Wait until an absolute control reaches the current value.",
                    ))
                    .changed()
                {
                    runtime.pickup_choice = Some(pickup);
                    runtime.reset_pickup();
                }
                if runtime.protocol() == Some(Protocol::Hui) {
                    ui.label(loc("HUI has eight faders."));
                }
            }
        });
    }

    pub fn response(&self) -> Value {
        let mut profiles = vec![json!({
            "id": MIXER_ID, "name": MIXER_NAME, "origin": "shipped", "protocol": "generic", "source": "",
        })];
        profiles.extend(self.profiles.iter().map(|profile| {
            json!({
                "id": profile.id, "name": profile.name,
                "origin": if profile.user { "user" } else { "shipped" },
                "protocol": profile.protocol.map_or("generic", Protocol::id), "source": profile.source,
            })
        }));
        json!({"profiles": profiles, "warnings": self.warnings})
    }
}

fn parse(
    bytes: &[u8],
    user: bool,
    location: String,
    learned: bool,
    warn: &mut impl FnMut(&str),
) -> Result<Profile, &'static str> {
    let root: Value = serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))
        .map_err(|_| "Invalid profile JSON.")?;
    if root["format"].as_u64() != Some(1) {
        return Err("Expected profile format 1.");
    }
    let id = root["id"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 80
                && !id.starts_with('.')
                && id.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(&byte)
                })
                && !matches!(
                    *id,
                    "auto"
                        | "none"
                        | "mcu"
                        | "hui"
                        | "generic.mackie-control"
                        | arturia::MINILAB_MCU
                        | arturia::KEYLAB_MCU
                        | MIXER_ID
                )
        })
        .ok_or("Invalid or reserved profile ID.")?;
    let name = text(&root["name"], 128).ok_or("Expected a profile name.")?;
    let source = text(&root["source"], 512);
    if !user && source.is_none() {
        return Err("Shipped profiles require a source.");
    }
    if root
        .get("protocol")
        .is_some_and(|protocol| protocol != "generic")
    {
        return Err("Only the generic protocol is supported.");
    }
    let identity = match root["match"].get("identity") {
        Some(identity) => handshake::IdentityMatch::read(identity)
            .map_err(&mut *warn)
            .ok(),
        None => None,
    };
    let patterns = match &root["match"]["portNames"] {
        Value::Array(patterns) => patterns.as_slice(),
        Value::Null if identity.is_some() => &[],
        _ => return Err("Expected match.portNames."),
    };
    let exact = root["match"].get("exactPortName");
    let learned_port = if learned {
        let name = exact
            .and_then(|name| text(name, 128))
            .ok_or("The learned profile requires an exact MIDI port name.")?;
        let id = root["match"]["portId"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .ok_or("The learned profile needs to be set up again for a specific MIDI port.")?;
        Some(Port {
            id,
            name: name.to_owned(),
        })
    } else {
        None
    };
    if patterns.len() + usize::from(exact.is_some()) > MAX_PATTERNS {
        return Err("Too many port-name patterns.");
    }
    let mut patterns: Vec<_> = patterns
        .iter()
        .filter_map(|pattern| {
            let pattern = pattern.as_str().and_then(PortPattern::parse);
            if pattern.is_none() {
                warn("Skipped port pattern. Use a literal name with optional ^ or $ anchors.");
            }
            pattern
        })
        .collect();
    if let Some(exact) = exact {
        let name = text(exact, 128).ok_or("Invalid exact MIDI port name.")?;
        patterns.push(PortPattern {
            text: name.to_ascii_lowercase(),
            start: true,
            end: true,
        });
    }
    if patterns.is_empty() && identity.is_none() {
        return Err("No supported port-name pattern.");
    }
    let setup = Setup::read(&root, warn);
    let mut declarations = BTreeMap::new();
    let mut hardware = feedback::Hardware::default();
    if let Some(entries) = root["controls"].as_array() {
        if entries.len() > MAX_CONTROLS {
            return Err("Too many profile controls.");
        }
        for (index, entry) in entries.iter().enumerate() {
            match declaration(entry, !user || learned) {
                Ok((address, decl)) => {
                    if let Some(&used) = declarations.keys().find(|&&used| address.conflicts(used))
                    {
                        let message = if address == used {
                            "duplicate MIDI address."
                        } else {
                            "MIDI address overlaps another profile control."
                        };
                        warn(&format!("Control {}: {message}", index + 1));
                    } else {
                        declarations.insert(address, decl);
                        if let Err(error) = hardware.read(address, entry) {
                            warn(&format!("Control {}: {error}", index + 1));
                        }
                    }
                }
                Err(error) => warn(&format!("Control {}: {error}", index + 1)),
            }
        }
    } else if root.get("controls").is_some() {
        return Err("Expected an array of controls.");
    }
    if declarations.is_empty()
        || !learned
            && !declarations.values().any(|decl| {
                matches!(
                    decl.role,
                    Role::Fader(_) | Role::Knob(_) | Role::MasterFader
                )
            })
    {
        return Err("Profile has no supported mixer controls.");
    }
    let mut controls = BTreeMap::new();
    let mut extended = BTreeMap::new();
    for (address, declaration) in declarations {
        if let Address::Plain(control) = address {
            controls.insert(control, declaration);
        } else {
            extended.insert(address, declaration);
        }
    }
    Ok(Profile {
        id: id.into(),
        name: name.into(),
        protocol: None,
        source: source.unwrap_or_default().into(),
        user,
        pickup: root["pickup"] != false,
        identity,
        setup,
        claims_port: root["claimAll"] == true,
        patterns,
        controls,
        extended,
        original_controls: None,
        hardware,
        learned_port,
        assignment_key: Some(ProfileKey {
            location,
            definition: ProgramDigest::of(root.to_string().as_bytes()).to_string(),
        }),
    })
}

fn text(value: &Value, max: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control))
}

fn declaration(entry: &Value, allow_actions: bool) -> Result<(Address, Declaration), &'static str> {
    let index = |max| {
        entry["index"]
            .as_u64()
            .filter(|i| (1..=max).contains(i))
            .map(|i| i as usize - 1)
            .ok_or("Invalid one-based role index.")
    };
    if !allow_actions
        && ["roleLeft", "command", "commandLeft"]
            .iter()
            .any(|key| entry.get(key).is_some())
    {
        return Err("Two-way and command roles are unsupported.");
    }
    let role = match entry["role"].as_str() {
        Some("fader") => Role::Fader(index(8)?),
        Some("knob") => Role::Knob(index(8)?),
        Some("master-fader") => Role::MasterFader,
        Some("bank-next") if !allow_actions => Role::Bank(8),
        Some("bank-prev") if !allow_actions => Role::Bank(-8),
        Some("mode-device") => Role::Mode(Mode::Device),
        Some("mode-volume") => Role::Mode(Mode::Volume),
        Some("mode-pan") => Role::Mode(Mode::Pan),
        Some("mode-send") => Role::CycleSends,
        Some("button" | "pad") => {
            index(128)?;
            Role::Free
        }
        Some(_) if allow_actions => {
            functions::read(entry).ok_or("Unsupported controller role or command.")?
        }
        _ => return Err("Unsupported mixer role."),
    };
    let channel = entry["channel"]
        .as_u64()
        .filter(|c| (1..=16).contains(c))
        .ok_or("Invalid MIDI channel.")? as u8
        - 1;
    let number = entry["number"].as_u64().ok_or("Invalid MIDI number.")?;
    let address = match entry["message"].as_str() {
        Some("cc") if number < 120 => Address::Plain(Control {
            kind: Kind::Cc,
            channel,
            number: number as u8,
        }),
        Some("note") if number < 128 => Address::Plain(Control {
            kind: Kind::Note,
            channel,
            number: number as u8,
        }),
        Some("cc14") if number < 32 => Address::Cc14 {
            channel,
            number: number as u8,
        },
        Some("nrpn") if number < 16384 => Address::Nrpn {
            channel,
            parameter: number as u16,
        },
        Some("cc" | "note" | "cc14" | "nrpn") => return Err("Invalid MIDI number."),
        _ => return Err("Unsupported MIDI message."),
    };
    let plain_cc = matches!(address, Address::Plain(Control { kind: Kind::Cc, .. }));
    let encoder = match entry.get("encoder").map(Value::as_str) {
        None | Some(Some("absolute")) => Encoder::Absolute,
        Some(Some("relative-twos")) if plain_cc => Encoder::Twos,
        Some(Some("relative-signbit")) if plain_cc => Encoder::SignBit,
        Some(Some("relative-offset")) if plain_cc => Encoder::Offset,
        Some(Some("relative-offset-direction")) if plain_cc => Encoder::OffsetDirection,
        _ => return Err("Unsupported encoder mode."),
    };
    if matches!(role, Role::Pair(_))
        && matches!(
            address,
            Address::Plain(Control {
                kind: Kind::Note,
                ..
            })
        )
    {
        return Err("Two-way controls require an encoder.");
    }
    let pad = entry["role"] == "pad";
    Ok((address, Declaration { role, encoder, pad }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ControllerService.cs:283-291
    #[test]
    fn f1009_only_absolute_single_message_controls_that_are_no_pads_take_a_pin() {
        let config = json!({
            "format": 1, "id": "synthetic.pins", "name": "Synthetic pins",
            "match": {"portNames": ["^Synthetic Pins$"]},
            "controls": [
                {"message": "cc", "role": "knob", "index": 1, "channel": 1, "number": 20},
                {"message": "cc", "role": "knob", "index": 2, "channel": 1, "number": 21,
                    "encoder": "relative-twos"},
                {"message": "note", "role": "button", "index": 1, "channel": 1, "number": 22},
                {"message": "note", "role": "pad", "index": 1, "channel": 1, "number": 23},
                {"message": "cc14", "role": "fader", "index": 1, "channel": 1, "number": 7},
                {"message": "nrpn", "role": "fader", "index": 2, "channel": 1, "number": 300}
            ]
        });
        let profile = parse(
            config.to_string().as_bytes(),
            true,
            "synthetic".into(),
            false,
            &mut |warning: &str| panic!("{warning}"),
        )
        .unwrap();
        assert_eq!(profile.assignments().count(), 6);
        let offered: Vec<_> = profile.pinnable_controls().map(Address::key).collect();
        assert_eq!(offered, ["cc:1:20", "note:1:22"]);
    }

    #[test]
    fn f1055_profile_learning_loader_reports_overlapping_midi_addresses() {
        let mut config = json!({
            "format": 1, "id": "synthetic.hires", "name": "Synthetic high resolution",
            "match": {"portNames": ["^Synthetic Mixer$"]},
            "controls": [
                {"message": "cc14", "role": "fader", "index": 1, "channel": 1, "number": 7},
                {"message": "cc", "role": "fader", "index": 2, "channel": 1, "number": 39},
                {"message": "cc", "role": "fader", "index": 3, "channel": 2, "number": 39}
            ]
        });
        for hires_first in [true, false] {
            let mut warnings = Vec::new();
            let profile = parse(
                config.to_string().as_bytes(),
                true,
                "synthetic".into(),
                false,
                &mut |message| warnings.push(message.to_owned()),
            )
            .unwrap();
            assert_eq!(
                warnings,
                ["Control 2: MIDI address overlaps another profile control."]
            );
            assert_eq!(
                profile.extended.contains_key(&Address::Cc14 {
                    channel: 0,
                    number: 7
                }),
                hires_first
            );
            assert_eq!(
                profile.controls.contains_key(&Control {
                    kind: Kind::Cc,
                    channel: 0,
                    number: 39
                }),
                !hires_first
            );
            assert!(profile.controls.contains_key(&Control {
                kind: Kind::Cc,
                channel: 1,
                number: 39
            }));
            config["controls"].as_array_mut().unwrap().swap(0, 1);
        }
    }

    #[test]
    fn profile_loader_orders_first_user_match_then_shipped_fallback() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let new_profile = |id, name, pattern, number| {
            json!({
                "format":1, "id":id, "name":name, "match":{"portNames":[pattern]},
                "controls":[{"role":"fader","index":1,"message":"cc","channel":1,"number":number}]
            })
        };
        let first = directory.path().join("a.json");
        let later = directory.path().join("z.json");
        std::fs::write(
            &first,
            new_profile("behringer.x-touch-mini", "Local", "^X-Touch Mini", 3).to_string(),
        )?;
        std::fs::write(
            &later,
            new_profile("fixture.overlap", "Overlap", "mini$", 6).to_string(),
        )?;
        let mut files = ProfileFiles::default();
        files.select(vec![later, first.clone()]);
        let catalog = Catalog::load(&files);
        assert!(catalog.warnings.is_empty());
        assert_eq!(catalog.matched("x-TOUCH mini").unwrap().name, "Local");
        assert_eq!(catalog.matched("Other Mini").unwrap().name, "Overlap");
        let response = catalog.response();
        let profiles = response["profiles"].as_array().unwrap();
        assert_eq!(profiles.len(), 10);
        assert_eq!(
            profiles
                .iter()
                .filter(|profile| profile["protocol"] == "generic")
                .count(),
            6
        );
        assert!(profiles.iter().any(
            |profile| profile["id"] == "generic.mackie-control" && profile["protocol"] == "mcu"
        ));
        assert!(
            profiles
                .iter()
                .any(|profile| profile["id"] == "hui" && profile["protocol"] == "hui")
        );
        files.select(vec![]);
        let catalog = Catalog::load(&files);
        assert_eq!(
            catalog.matched("x-touch mini").unwrap().name,
            "Behringer X-Touch Mini"
        );
        assert!(catalog.matched("Other Mini").is_none());
        Ok(())
    }

    #[test]
    fn f1055_identity_beats_the_port_name_and_a_closer_identity_beats_a_vaguer_one()
    -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let maker = "00 20 6B";
        let entries = [
            ("a-name", json!({"portNames":["^stage"]})),
            ("b-maker", json!({"identity":{"manufacturer":maker}})),
            (
                "c-model",
                json!({"identity":{"manufacturer":maker,"family":"0200","model":"04,00"}}),
            ),
            (
                "d-other-port",
                json!({"portNames":["^daw"],"identity":{"manufacturer":maker,"family":"0200","model":"0400"}}),
            ),
            (
                "e-later",
                json!({"identity":{"manufacturer":maker,"family":"0200","model":"0400"}}),
            ),
        ];
        let paths = entries.map(|(name, matches)| {
            let path = directory.path().join(format!("{name}.json"));
            let profile = json!({
                "format":1,"id":name,"name":name,"match":matches,
                "controls":[{"role":"fader","index":1,"message":"cc","channel":1,"number":3}],
            });
            std::fs::write(&path, profile.to_string()).unwrap();
            path
        });
        let mut files = ProfileFiles::default();
        files.select(paths.into());
        let catalog = Catalog::load(&files);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let reply = |model| {
            let message = [
                0xf0, 0x7e, 0, 6, 2, 0, 0x20, 0x6b, 2, 0, model, 0, 1, 2, 3, 4, 0xf7,
            ];
            MidiIdentity::parse(&message)
        };
        let id = |name, reply: Option<MidiIdentity>| {
            let found = catalog.identified(name, reply.as_ref());
            found.map(|profile| profile.id.as_str())
        };
        assert_eq!(id("Stage Keys", None), Some("a-name"));
        assert_eq!(id("Unknown", None), None);
        assert_eq!(id("Stage Keys", reply(4)), Some("c-model"));
        assert_eq!(id("Stage Keys", reply(5)), Some("b-maker"));
        assert_eq!(id("DAW Port", reply(4)), Some("c-model"));
        assert_eq!(id("X-Touch Mini", reply(4)), Some("c-model"));
        assert_eq!(id("X-Touch Mini", None), Some("behringer.x-touch-mini"));
        let foreign =
            MidiIdentity::parse(&[0xf0, 0x7e, 0, 6, 2, 0x42, 2, 0, 4, 0, 1, 2, 3, 4, 0xf7]);
        assert_eq!(id("Unknown", foreign), None);
        Ok(())
    }

    #[test]
    fn f1055_a_profile_without_usable_messages_says_which_one_was_left_out() {
        let read = |matches: Value, init: Value| {
            let profile = json!({
                "format":1,"id":"user.setup","name":"Setup","match":matches,"init":init,
                "controls":[{"role":"fader","index":1,"message":"cc","channel":1,"number":3}],
            });
            let mut warnings = Vec::new();
            let result = parse(
                profile.to_string().as_bytes(),
                true,
                String::new(),
                false,
                &mut |warning: &str| warnings.push(warning.to_owned()),
            );
            (result.map(|profile| profile.setup.init), warnings)
        };
        let named = json!({"portNames":["^setup"]});
        let messages = json!([
            "9F 0C 7F", "9F 0C", "0C 7F", "F0 01", "F0 90 F7", "zz", 4, "C0 05"
        ]);
        let (init, warnings) = read(named.clone(), messages);
        assert_eq!(init, Ok(vec![vec![0x9f, 0x0c, 0x7f], vec![0xc0, 5]]));
        assert_eq!(warnings.len(), 6);
        assert_eq!(warnings[0], "Skipped init message \"9F 0C\".");

        let mut unusable = named;
        unusable["identity"] = json!({"manufacturer":"00 20"});
        let (init, warnings) = read(unusable, json!([]));
        assert_eq!(init, Ok(vec![]), "the port name still matches");
        assert!(warnings[0].contains("manufacturer"), "{warnings:?}");
        let (init, _) = read(
            json!({"identity":{"manufacturer":"42","model":"1"}}),
            json!([]),
        );
        assert!(init.is_err());
    }

    /// ControllerProfile.cs:313-326 takes every message of any length.
    #[test]
    fn f1055_a_setup_can_have_many_messages_and_long_ones() {
        let hex = |bytes: &[u8]| {
            let pairs: Vec<_> = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
            pairs.join(" ")
        };
        let light = |index: u8| vec![0x90, index, 1];
        let mut display = vec![0x20; 600];
        display[0] = 0xf0;
        display[599] = 0xf7;
        let mut init: Vec<_> = (0..100).map(|index| hex(&light(index))).collect();
        init.push(hex(&display));
        // One entry can hold more than one message.
        init.push("F0 01 F7 B0 07 7F, FF".into());
        let profile = json!({
            "format":1,"id":"user.long","name":"Long","match":{"portNames":["^long"]},
            "init":init,
            "controls":[{"role":"knob","index":1,"message":"cc","channel":1,"number":1}],
        });
        let bytes = profile.to_string();
        let read = parse(
            bytes.as_bytes(),
            true,
            String::new(),
            false,
            &mut |warning: &str| panic!("{warning}"),
        );
        let mut expected: Vec<_> = (0..100).map(light).collect();
        expected.push(display);
        expected.extend([vec![0xf0, 1, 0xf7], vec![0xb0, 7, 0x7f], vec![0xff]]);
        assert_eq!(read.unwrap().setup.init, expected);
    }

    #[test]
    fn f1055_launchkey_routes_on_matched_daw_pair_only() -> io::Result<()> {
        let catalog = Catalog::default();
        for port in [
            "Unknown MCU/HUI",
            "MiniLab 3 MCU/HUI backup",
            "Launchkey MK3 49 LKMK3 MIDI Out",
        ] {
            assert!(catalog.matched(port).is_none(), "{port}");
        }
        for (port, id) in [
            ("MiniLab 3 MCU/HUI", arturia::MINILAB_MCU),
            ("MIDIIN3 (MiniLab3)", arturia::MINILAB_MCU),
            ("MiniLab3:MiniLab 3 MCU/HUI 42:3", arturia::MINILAB_MCU),
            ("KL Essential 61 mk3 MCU/HUI", arturia::KEYLAB_MCU),
            ("KeyLab Essential 61 mk3 MCU/HUI", arturia::KEYLAB_MCU),
        ] {
            let profile = catalog.matched(port).unwrap();
            assert_eq!(profile.id, id, "{port}");
            assert_eq!(profile.protocol, Some(Protocol::Mcu));
            assert!(profile.pickup);
        }
        let mut runtime = Runtime::default();
        let input = "Launchkey MK3 49 LKMK3 DAW Out";
        let output = "Launchkey MK3 49 LKMK3 DAW In";
        assert!(runtime.rematch(&catalog, input, true));
        assert!(runtime.launchkey_mode(input, output));
        assert!(!runtime.launchkey_mode(input, "Launchkey MK3 49 LKMK3 MIDI In"));
        assert!(!runtime.launchkey_mode(input, "Launchkey MK3 61 LKMK3 DAW In"));
        assert!(!runtime.launchkey_mode(input, "Other"));

        let directory = tempfile::tempdir()?;
        let path = directory.path().join("local.json");
        std::fs::write(
            &path,
            json!({
                "format":1,"id":LAUNCHKEY_ID,"name":"Local Launchkey",
                "match":{"portNames":["^Launchkey MK3"]},
                "controls":[{"role":"fader","index":1,"message":"cc","channel":1,"number":3}],
                "init":["9F 0C 7F"]
            })
            .to_string(),
        )?;
        let mut files = ProfileFiles::default();
        files.select(vec![path]);
        let local = Catalog::load(&files);
        assert_eq!(local.matched(input).unwrap().name, "Local Launchkey");
        assert!(local.warnings.is_empty());
        let setup = &local.matched(input).unwrap().setup;
        assert_eq!(setup.init, [[0x9f, 0x0c, 0x7f]]);
        assert!(setup.release.is_empty());
        assert!(runtime.rematch(&local, input, true));
        assert!(!runtime.launchkey_mode(input, output));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn f1055_user_profile_folder_bounds_scan_and_refuses_links() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let folder = root.join("controllers");
        std::fs::create_dir(&folder)?;
        let outside = root.join("outside.json");
        std::fs::write(&outside, b"{}")?;
        std::os::unix::fs::symlink(&outside, folder.join("link.json"))?;
        std::fs::hard_link(&outside, folder.join("hard.json"))?;
        std::fs::write(folder.join("pages.json"), b"{}")?;
        let mut files = ProfileFiles::default();
        files.reload_managed(&folder);
        assert_eq!(
            Catalog::load(&files).warnings,
            [
                "hard.json: Expected a profile file without hard links.",
                "link.json: Profile file could not be opened as a regular file.",
            ]
        );

        let link = root.join("link");
        std::os::unix::fs::symlink(&folder, &link)?;
        files.reload_managed(&link);
        assert_eq!(
            Catalog::load(&files).warnings,
            ["Controller folder could not be read."]
        );

        for number in 0..MAX_FILES {
            std::fs::write(folder.join(format!("{number}.json")), b"{}")?;
        }
        files.reload_managed(&folder);
        assert_eq!(
            Catalog::load(&files).warnings,
            ["Controller folder exceeds 16 profiles or 256 entries."]
        );
        let many = root.join("many");
        std::fs::create_dir(&many)?;
        for number in 0..=MAX_DIRECTORY_ENTRIES {
            std::fs::write(many.join(format!("{number}.txt")), b"")?;
        }
        files.reload_managed(&many);
        assert_eq!(
            Catalog::load(&files).warnings,
            ["Controller folder exceeds 16 profiles or 256 entries."]
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn profile_loader_refuses_replacement_links_and_oversized_files() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let approved = directory.path().join("approved.json");
        let adjacent = directory.path().join("unselected.json");
        std::fs::write(&adjacent, b"{}")?;
        let mut files = ProfileFiles::default();
        files.select(vec![approved.clone()]);
        std::os::unix::fs::symlink(&adjacent, &approved)?;
        assert_eq!(
            Catalog::load(&files).warnings,
            ["approved.json: Profile file could not be opened as a regular file."],
        );
        std::fs::remove_file(&approved)?;
        let large = File::create(approved)?;
        large.set_len(MAX_BYTES + 1)?;
        assert_eq!(
            Catalog::load(&files).warnings,
            ["approved.json: Profile exceeds 64 KiB."]
        );
        Ok(())
    }
}
