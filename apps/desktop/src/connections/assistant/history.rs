// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use eframe::egui::{self, Ui};
use ndms_assistant::{ManualTopic, manual_topic};
use ndms_project::{LockedFile, ProjectDocument};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::theme;

mod step;

const VERSION: u32 = 1;
const MAX_CHATS: usize = 32;
const MAX_GUIDES: usize = 4;
const MAX_GUIDE: usize = 512;
/// Tool steps count too, and one request can have 25 of them.
const MAX_TURNS: usize = 256;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_QUESTION: usize = 4_096;
const MAX_ANSWER: usize = 16 * 1024;
const TITLE_LENGTH: usize = 60;

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Turn {
    pub(super) question: String,
    pub(super) answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    step: Option<step::Step>,
    /// The model wrote this beside its tool calls, so the same request goes on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    before_tools: bool,
    /// The answer is the model's summary of everything before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    summary: bool,
    /// Manual sections with steps the app can point at, offered below the answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    guides: Vec<String>,
}

impl Turn {
    pub(super) fn message(question: String, answer: String) -> Self {
        Self {
            question,
            answer,
            step: None,
            before_tools: false,
            summary: false,
            guides: Vec::new(),
        }
    }

    pub(super) fn with_guides(self, guides: Vec<String>) -> Self {
        Self { guides, ..self }
    }

    fn summary(text: String) -> Self {
        Self {
            summary: true,
            ..Self::message(String::new(), text)
        }
    }

    pub(super) fn before_tools(self) -> Self {
        Self {
            before_tools: true,
            ..self
        }
    }

    fn valid(&self) -> bool {
        if self.summary {
            return self.question.is_empty()
                && self.step.is_none()
                && !self.before_tools
                && self.guides.is_empty()
                && valid_text(&self.answer, MAX_ANSWER);
        }
        if self.guides.len() > MAX_GUIDES || self.guides.iter().any(|guide| guide.len() > MAX_GUIDE)
        {
            return false;
        }
        valid_text(&self.question, MAX_QUESTION)
            && match &self.step {
                Some(step) => self.answer.is_empty() && !self.before_tools && step.valid(),
                None => valid_text(&self.answer, MAX_ANSWER),
            }
    }
}

fn valid_text(text: &str, max: usize) -> bool {
    !text.trim().is_empty()
        && text.len() <= max
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Chat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    turns: Vec<Turn>,
}

impl Chat {
    fn title(&self) -> String {
        self.title.clone().unwrap_or_else(|| {
            self.turns
                .first()
                .map_or_else(|| "New chat".into(), |turn| title_from(&turn.question))
        })
    }

    fn valid(&self) -> bool {
        self.title
            .as_ref()
            .is_none_or(|title| valid_text(title, TITLE_LENGTH * 4) && title_from(title) == *title)
            && (1..=MAX_TURNS).contains(&self.turns.len())
            && !self.turns[0].summary
            && self.turns.iter().all(Turn::valid)
    }
}

fn title_from(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= TITLE_LENGTH {
        line
    } else {
        let prefix: String = line.chars().take(TITLE_LENGTH - 1).collect();
        format!("{}…", prefix.trim_end())
    }
}

#[derive(Clone, Copy)]
enum Destination {
    New,
    Saved(usize),
}

impl Destination {
    fn index(self) -> Option<usize> {
        match self {
            Self::New => None,
            Self::Saved(index) => Some(index),
        }
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u32,
    chats: Vec<Chat>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            version: VERSION,
            chats: Vec::new(),
        }
    }
}

impl Saved {
    fn valid(&self) -> bool {
        self.version == VERSION
            && self.chats.len() <= MAX_CHATS
            && self.chats.iter().all(Chat::valid)
    }
}

#[derive(Default)]
pub(super) struct History {
    root: Option<PathBuf>,
    file: Option<PathBuf>,
    saved: Saved,
    current: Option<usize>,
    draft: Chat,
    first_visible: usize,
    confirm_remove: bool,
    confirm_switch: Option<Destination>,
    rename: Option<String>,
    unavailable: bool,
    pending_first_write: bool,
    pending_migration: Option<PathBuf>,
    status: Option<&'static str>,
}

impl History {
    pub(super) fn new(root: Option<&Path>) -> Self {
        Self {
            root: root.map(|root| root.join("assistant").join("chats")),
            ..Self::default()
        }
    }

    fn file_for(&self, document: &ProjectDocument) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        let project = document.root();
        if project.as_os_str().is_empty() {
            return None;
        }
        // Include the location so a copied or imported project cannot claim another chat by UID.
        let path = fs::canonicalize(project)
            .or_else(|_| std::path::absolute(project))
            .ok()?;
        let mut identity = path.as_os_str().as_encoded_bytes().to_vec();
        if let Some(uid) = document.manifest()["uid"].as_str() {
            identity.push(0);
            identity.extend_from_slice(uid.as_bytes());
        }
        let key = ndms_custom::ProgramDigest::of(&identity);
        Some(root.join(format!("{key}.json")))
    }

    pub(super) fn open_project(&mut self, document: &ProjectDocument) {
        self.open(self.file_for(document));
    }

    fn open(&mut self, file: Option<PathBuf>) {
        *self = Self {
            root: self.root.take(),
            file,
            ..Self::default()
        };
        if let Some(file) = &self.file {
            match read(file) {
                Ok(saved) => self.saved = saved,
                Err(_) => {
                    self.unavailable = true;
                    self.status = Some("Saved Assistant chats could not be loaded.");
                }
            }
        }
        self.select((!self.saved.chats.is_empty()).then_some(0));
    }

    pub(super) fn project_saved(&mut self, before: &ProjectDocument, after: &ProjectDocument) {
        let file = self.file_for(after);
        if file == self.file || (file.is_some() && file == self.pending_migration) {
            if self.pending_first_write || self.pending_migration.is_some() {
                self.change(self.saved.clone());
            }
            return;
        }
        let first_save = before.root().as_os_str().is_empty();
        let legacy_upgrade = before.root() == after.root() && before.manifest()["uid"].is_null();
        match file {
            Some(file) if first_save => {
                self.file = Some(file);
                if !self.saved.chats.is_empty() {
                    self.pending_first_write = true;
                    self.change(self.saved.clone());
                }
            }
            Some(file) if legacy_upgrade && !self.unavailable => {
                if self.saved.chats.is_empty() {
                    self.file = Some(file);
                } else {
                    self.pending_migration = Some(file);
                    self.change(self.saved.clone());
                }
            }
            file => self.open(file),
        }
    }

    pub(super) fn enter_mode(&mut self, mode: super::Mode) {
        self.first_visible = match mode {
            super::Mode::Ask => 0,
            super::Mode::Act => self.draft.turns.len(),
        };
    }

    pub(super) fn previous_question(&self) -> Option<&str> {
        let mut turns = self.draft.turns.iter().rev();
        turns
            .find(|turn| !turn.summary)
            .map(|turn| turn.question.as_str())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.draft.turns.is_empty()
    }

    /// The chat as the model reads it: the latest summary, then questions, answers and a short
    /// note per tool step.
    pub(super) fn for_model(&self) -> Vec<Value> {
        let turns = &self.draft.turns;
        let from = turns.iter().rposition(|turn| turn.summary).unwrap_or(0);
        self.messages(from).map(|(_, message)| message).collect()
    }

    /// The turn where a message of [`Self::for_model`] starts, or the end of the chat.
    pub(super) fn turn_of(&self, message: usize) -> usize {
        let turns = &self.draft.turns;
        let from = turns.iter().rposition(|turn| turn.summary).unwrap_or(0);
        let mut messages = self.messages(from);
        messages.nth(message).map_or(turns.len(), |(turn, _)| turn)
    }

    /// What the user asked for in this chat, newest first.
    pub(super) fn requests(&self) -> impl Iterator<Item = String> {
        let mut requests: Vec<_> = self
            .messages(0)
            .filter(|(_, message)| message["role"] == "user")
            .filter_map(|(_, message)| message["content"].as_str().map(str::to_owned))
            .collect();
        requests.reverse();
        requests.into_iter()
    }

    /// Whether this chat already names the skill as a step.
    pub(super) fn has_skill(&self, id: &str) -> bool {
        self.draft
            .turns
            .iter()
            .any(|turn| turn.step.as_ref().is_some_and(|step| step.is_skill(id)))
    }

    /// Put a summary before the turn it does not cover any more. The turns it covers stay.
    pub(super) fn insert_summary(&mut self, before: usize, text: String) -> bool {
        let summary = Turn::summary(text);
        let turns = &mut self.draft.turns;
        if turns.len() >= MAX_TURNS || !(1..=turns.len()).contains(&before) || !summary.valid() {
            return false;
        }
        turns.insert(before, summary);
        if before < self.first_visible {
            self.first_visible += 1;
        }
        true
    }

    fn messages(&self, from: usize) -> impl Iterator<Item = (usize, Value)> {
        let mut messages = Vec::new();
        let mut asked = None;
        for (index, turn) in self.draft.turns.iter().enumerate().skip(from) {
            if turn.summary {
                asked = None;
                messages.push((index, ndms_assistant::summary_message(&turn.answer)));
                continue;
            }
            // The steps of one request share its question.
            if asked != Some(&turn.question) {
                asked = Some(&turn.question);
                messages.push((index, json!({"role":"user","content":turn.question})));
            }
            let answer = match &turn.step {
                Some(step) => step.for_model(),
                None => {
                    if !turn.before_tools {
                        asked = None;
                    }
                    turn.answer.clone()
                }
            };
            messages.push((index, json!({"role":"assistant","content":answer})));
        }
        messages.into_iter()
    }

    pub(super) fn full(&self) -> bool {
        self.draft.turns.len() >= MAX_TURNS
    }

    pub(super) fn refine_manual_result(&mut self, previous: Turn, answer: Turn) {
        if answer.valid()
            && self.has_unsaved_turns()
            && let Some(last) = self.draft.turns.last_mut()
            && *last == previous
        {
            *last = answer;
        }
    }

    pub(super) fn record(&mut self, turn: Turn) -> Result<(), String> {
        if self.full() || !turn.valid() {
            return Err(turn.answer);
        }
        self.draft.turns.push(turn);
        Ok(())
    }

    fn select(&mut self, index: Option<usize>) {
        self.current = index;
        self.draft = index.map_or_else(Chat::default, |index| self.saved.chats[index].clone());
        self.confirm_remove = false;
        self.confirm_switch = None;
        self.rename = None;
    }

    fn has_unsaved_turns(&self) -> bool {
        self.current.map_or(!self.draft.turns.is_empty(), |index| {
            self.draft.turns != self.saved.chats[index].turns
        })
    }

    fn change(&mut self, candidate: Saved) -> bool {
        if self.unavailable {
            return false;
        }
        let encoded = serde_json::to_vec(&candidate).expect("Assistant history serializes");
        if !candidate.valid() || encoded.len() > MAX_BYTES {
            self.status = Some("Chat storage is full or the title is invalid.");
            return false;
        }
        if let Some(destination) = &self.pending_migration {
            if migrate(
                self.file.as_deref().expect("legacy chat file"),
                destination,
                &self.saved,
            )
            .is_err()
            {
                self.status = Some("Could not move the saved chats to the updated project.");
                return false;
            }
            self.file = self.pending_migration.take();
            self.status = Some("Chat history saved on this device.");
            if self.saved == candidate {
                return true;
            }
        }
        if let Some(file) = &self.file {
            let empty = Saved::default();
            let previous = if self.pending_first_write {
                &empty
            } else {
                &self.saved
            };
            if write(file, previous, &encoded).is_err() {
                self.status = Some("Could not save Assistant chats. The chats are still open.");
                return false;
            }
            self.pending_first_write = false;
            self.status = Some("Chat history saved on this device.");
        } else {
            self.status = Some("Save the project to keep this chat on this device.");
        }
        self.saved = candidate;
        true
    }

    fn save_chat(&mut self) {
        let mut candidate = self.saved.clone();
        if let Some(index) = self.current {
            candidate.chats.remove(index);
        }
        candidate.chats.insert(0, self.draft.clone());
        if self.change(candidate) {
            self.select(Some(0));
        }
    }

    fn rename_chat(&mut self, title: &str) -> bool {
        let Some(index) = self.current else {
            return false;
        };
        let title = title_from(title);
        if !valid_text(&title, TITLE_LENGTH * 4) {
            return false;
        }
        let mut candidate = self.saved.clone();
        candidate.chats[index].title = Some(title.clone());
        if self.change(candidate) {
            self.draft.title = Some(title);
            return true;
        }
        false
    }

    fn show_rename(&mut self, ui: &mut Ui, focus: bool) {
        let Some(mut name) = self.rename.take() else {
            return;
        };
        let (save, cancel) = ui
            .horizontal_wrapped(|ui| {
                let entry = theme::text_edit(
                    ui,
                    egui::TextEdit::singleline(&mut name)
                        .hint_text(loc("Chat name"))
                        .char_limit(256)
                        .desired_width(145.0),
                );
                if focus {
                    entry.request_focus();
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), entry.id) {
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(name.chars().count()),
                            )));
                        state.store(ui.ctx(), entry.id);
                    }
                }
                let pressed_enter = (entry.has_focus() || entry.lost_focus())
                    && ui.input(|input| input.key_pressed(egui::Key::Enter));
                let pressed_escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
                let save = ui
                    .add_enabled(
                        !name.trim().is_empty(),
                        theme::quiet_button(loc("Save name")),
                    )
                    .clicked();
                let cancel = ui.add(theme::quiet_button(loc("Cancel rename"))).clicked();
                (save || pressed_enter, cancel || pressed_escape)
            })
            .inner;
        if cancel || (save && self.rename_chat(&name)) {
            return;
        }
        self.rename = Some(name);
    }

    pub(super) fn show(&mut self, ui: &mut Ui) -> bool {
        let mut requested = None;
        let mut select = None;
        let mut remove = false;
        let mut focus_rename = false;
        let title = self.draft.title();
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("assistant-chat-history")
                .selected_text(&title)
                .width((ui.available_width() - 95.0).clamp(85.0, 165.0))
                .truncate()
                .show_ui(ui, |ui| {
                    if self.saved.chats.is_empty() {
                        ui.label(loc("No saved chats"));
                    }
                    for (index, chat) in self.saved.chats.iter().enumerate() {
                        if ui
                            .add(egui::Button::selectable(self.current == Some(index), chat.title()).truncate())
                            .clicked()
                            && self.current != Some(index)
                        {
                            requested = Some(Destination::Saved(index));
                        }
                    }
                })
                .response
                .widget_info(|| egui::WidgetInfo {
                    current_text_value: Some(title.clone()),
                    ..egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, true, loc("Chat history"))
                });
            let clear=ui.add(theme::quiet_button(loc("New chat")));
            super::manual::outline(ui,&clear,"ui:assistant.clear");
            if clear.clicked() {
                requested = Some(Destination::New);
            }
            let changed = self.pending_first_write || self.pending_migration.is_some()
                || self.has_unsaved_turns();
            if ui.add_enabled(
                self.root.is_some() && !self.unavailable && !self.draft.turns.is_empty() && changed,
                theme::quiet_button(loc("Save chat")),
            ).on_hover_text(loc("Keep the entire Ask and Act chat, including tool arguments and results, on this device. Review them for private text before saving.")).clicked() {
                self.save_chat();
            }
            if ui.add_enabled(self.current.is_some(), theme::quiet_button(loc("Rename chat"))).clicked() {
                self.rename = Some(self.draft.title());
                focus_rename = true;
                self.confirm_remove = false;
                self.confirm_switch = None;
            }
            if ui.add_enabled(self.current.is_some(), theme::quiet_button(loc("Remove chat"))).clicked() {
                self.confirm_remove = true;
                self.confirm_switch = None;
                self.rename = None;
            }
        });
        if self.root.is_some() && !self.draft.turns.is_empty() && self.current.is_none() {
            ui.label(theme::secondary(loc(
                "Save chat keeps these messages and tool results on this device.",
            )));
        }
        self.show_rename(ui, focus_rename);
        if let Some(destination) = requested {
            self.rename = None;
            self.confirm_remove = false;
            if self.has_unsaved_turns() {
                self.confirm_switch = Some(destination);
            } else {
                select = Some(destination.index());
            }
        }
        if let Some(destination) = self.confirm_switch {
            ui.horizontal_wrapped(|ui| {
                ui.label(loc("Discard the unsaved messages in this chat?"));
                if ui
                    .add(theme::quiet_button(loc("Discard unsaved messages")))
                    .clicked()
                {
                    select = Some(destination.index());
                }
                if ui.add(theme::quiet_button(loc("Keep editing"))).clicked() {
                    self.confirm_switch = None;
                }
            });
        }
        if self.confirm_remove {
            ui.horizontal_wrapped(|ui| {
                ui.label(if self.has_unsaved_turns() {
                    "Remove this saved chat and discard its unsaved messages?"
                } else {
                    "Remove this saved chat?"
                });
                remove = ui
                    .add(theme::quiet_button(loc("Remove saved chat")))
                    .clicked();
                if ui.add(theme::quiet_button(loc("Cancel removal"))).clicked() {
                    self.confirm_remove = false;
                }
            });
        }
        if remove && let Some(index) = self.current {
            let mut candidate = self.saved.clone();
            candidate.chats.remove(index);
            if self.change(candidate) {
                select = Some((!self.saved.chats.is_empty()).then_some(0));
            }
        }
        if let Some(index) = select {
            self.first_visible = 0;
            self.select(index);
        }
        if let Some(status) = self.status {
            ui.label(theme::secondary(status));
        }
        select.is_some()
    }

    /// Show the chat and return the manual section whose steps the user asked to see.
    pub(super) fn show_transcript(
        &self,
        ui: &mut Ui,
        running: Option<&Turn>,
    ) -> Option<ManualTopic> {
        if self.draft.turns.len() <= self.first_visible && running.is_none() {
            return None;
        }
        let mut chosen = None;
        egui::ScrollArea::vertical()
            .id_salt(("assistant-chat-transcript", self.current))
            .max_height(170.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for (index, turn) in self
                    .draft
                    .turns
                    .iter()
                    .chain(running)
                    .enumerate()
                    .skip(self.first_visible)
                {
                    ui.push_id((index, &turn.question), |ui| {
                        if turn.summary {
                            ui.collapsing(
                                theme::secondary(loc("Earlier messages summarized for the model")),
                                |ui| ui.label(&turn.answer),
                            );
                            return;
                        }
                        ui.label(theme::secondary(loc("You")));
                        ui.label(&turn.question);
                        ui.label(theme::secondary(loc("Assistant")));
                        if let Some(step) = &turn.step {
                            step.show(ui);
                        } else {
                            let link = super::markdown::reply(ui, &turn.answer);
                            chosen = link
                                .as_deref()
                                .and_then(super::manual::walkthrough)
                                .or(chosen);
                        }
                        let guides = turn.guides.iter().filter_map(|guide| manual_topic(guide));
                        for topic in guides.filter(|topic| !topic.steps.is_empty()) {
                            let label = format!("Show me: {}", topic.hit.title);
                            if ui.add(theme::quiet_button(label)).clicked() {
                                chosen = Some(topic);
                            }
                        }
                    });
                }
            });
        chosen
    }
}

fn checked_parent(path: &Path, create: bool) -> io::Result<PathBuf> {
    let chats = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let assistant = chats.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let state = assistant.parent().ok_or(io::ErrorKind::InvalidInput)?;
    checked_folders(state, &[assistant, chats], create)
}

/// Resolve nested folders below the state folder and refuse links that lead elsewhere.
pub(super) fn checked_folders(
    state: &Path,
    folders: &[&Path],
    create: bool,
) -> io::Result<PathBuf> {
    let mut real = match state.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() && !redirected(&metadata) => state.canonicalize()?,
        Ok(_) => return Err(io::ErrorKind::PermissionDenied.into()),
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(state)?;
            let metadata = state.symlink_metadata()?;
            if !metadata.is_dir() || redirected(&metadata) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            state.canonicalize()?
        }
        Err(error) => return Err(error),
    };
    for folder in folders {
        real.push(folder.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        if create
            && let Err(error) = fs::create_dir(&real)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
        let metadata = real.symlink_metadata()?;
        if !metadata.is_dir() || redirected(&metadata) || real.canonicalize()? != real {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(real)
}

pub(super) fn redirected(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn read(path: &Path) -> io::Result<Saved> {
    let root = match checked_parent(path, false) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    };
    read_file(&root.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?))
}

fn read_file(path: &Path) -> io::Result<Saved> {
    match fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.is_file()
                && !redirected(&metadata)
                && metadata.len() <= MAX_BYTES as u64 => {}
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let saved: Saved = serde_json::from_slice(&bytes)?;
    if !saved.valid() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(saved)
}

fn lock_for(root: &Path) -> io::Result<LockedFile> {
    let path = root.join("write.lock");
    if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file() || redirected(&m)) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    Ok(LockedFile::try_exclusive(lock)?)
}

fn write(path: &Path, previous: &Saved, encoded: &[u8]) -> io::Result<()> {
    let root = checked_parent(path, true)?;
    let _lock = lock_for(&root)?;
    let file = root.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    if read_file(&file)? != *previous {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let mut staged = tempfile::NamedTempFile::new_in(&root)?;
    staged.write_all(encoded)?;
    staged.flush()?;
    staged.as_file().sync_all()?;
    checked_parent(path, false)?;
    staged.persist(file)?;
    Ok(())
}

fn migrate(from: &Path, to: &Path, previous: &Saved) -> io::Result<()> {
    let root = checked_parent(from, false)?;
    if checked_parent(to, false)? != root {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let _lock = lock_for(&root)?;
    let source = root.join(from.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    let destination = root.join(to.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    if read_file(&source)? != *previous {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    match destination.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
        Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
    }
    checked_parent(to, false)?;
    fs::rename(source, destination)
}

#[cfg(test)]
mod tests;
