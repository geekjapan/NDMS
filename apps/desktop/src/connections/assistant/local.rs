// SPDX-License-Identifier: AGPL-3.0-only
// Connection flow, waiting and fallback adapted from Nota ModelConnection and ModelResponder,
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Ui};
use ndms_assistant::{
    AssistantError, Cancellation, ChatModel, Compaction, Conversation, Grounding, ModelAddress,
    ModelInfo, ModelProtocol, ModelReply, ModelServer, Patience, SkillNote, ToolDescriptor,
    ToolSupport, act_prompt, manual_query_prefix, search_manual_in_language, skill_text,
};
use ndms_session::{ProjectSession, Stamp, TrackId};
use serde_json::Value;

use super::{
    Mode,
    history::Turn,
    tools::{Call, Offer, Published, Run, Sharing},
};
use crate::theme;

mod link;
mod settings;
mod skills;
use link::Link;
use settings::Step;
pub(super) use skills::Skills;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Target {
    pub stamp: Stamp,
    pub track: TrackId,
}

pub(super) struct Context<'a> {
    pub target: Target,
    pub session: &'a ProjectSession,
}

#[derive(Default)]
pub(super) struct Access<'a> {
    pub session: Option<&'a ProjectSession>,
    pub scripts: Option<&'a crate::scripting::ScriptPanel>,
    pub device: Option<super::device::Device>,
    pub script_context: Option<&'a str>,
    pub previous: Option<&'a str>,
    pub chat_full: bool,
    /// Whether an Act request may start. It needs no track to create one.
    pub can_act: bool,
    pub history: Option<&'a super::history::History>,
    pub language: &'static str,
}

#[derive(Default)]
pub(super) struct LocalPanel {
    link: Link,
    protocol: ModelProtocol,
    address: String,
    name: String,
    key_text: String,
    filter: String,
    /// What the user asked for while it waits for permission or for the API key.
    step: Option<Step>,
    discovery: Option<settings::Discovery>,
    models: Vec<ModelInfo>,
    question: String,
    enabled: bool,
    offer_tools: bool,
    include_earlier: bool,
    sharing: Sharing,
    pub(super) pinned: Vec<String>,
    model: Option<ChatModel>,
    grounding: Grounded,
    pub(super) skills: Skills,
    /// The skills of the request just sent, for the chat.
    attached: Vec<Turn>,
    pending: Option<Pending>,
    pub(super) continuation: Option<Run>,
    finished: Option<Turn>,
    answer: Option<String>,
    status: Option<&'static str>,
    manual_query: Option<String>,
}

/// The manual sections for the request as typed, searched again only when it changes.
#[derive(Default)]
struct Grounded {
    request: String,
    language: &'static str,
    found: Grounding,
}

impl Grounded {
    fn for_request(&mut self, request: &str, language: &'static str) -> &Grounding {
        if self.request != request || self.language != language {
            let hits = search_manual_in_language(
                manual_query_prefix(request),
                language,
                4,
                &Cancellation::default(),
            );
            *self = Self {
                request: request.to_owned(),
                language,
                found: Grounding::new(&hits.unwrap_or_default()),
            };
        }
        &self.found
    }
}

pub(super) enum Reply {
    Message(Turn),
    Act(Target, String),
    /// What the model wrote beside its calls, and the first of them.
    Tool(Option<Turn>, Box<Call>),
    /// A summary for the chat and the turn it goes before. The request goes on.
    Summary(usize, String),
}

/// One request as previewed.
enum Outgoing {
    /// A short JSON edit of the selected track.
    Edit(Target, String),
    Chat(Box<Draft>),
}

/// A chat ready to send.
struct Draft {
    /// What goes out, or what goes out if a summary cannot be had.
    chat: Conversation,
    compaction: Option<Compact>,
    /// The instructions for a model that turns out to take no tools.
    without_tools: Option<String>,
    grounding: Grounding,
    skills: Vec<Turn>,
}

struct Compact {
    plan: Compaction,
    /// The turn the summary goes before.
    before: usize,
}

enum Update {
    /// The chat with its summary, or nothing when the model gave none.
    Summary(Option<(String, Conversation)>),
    /// The server refused the tools, so the same request went out without them.
    WithoutTools,
    Text(String),
    Done(Result<ModelReply, AssistantError>),
}

struct Pending {
    target: Option<Target>,
    ask: Option<String>,
    plain_script_context: Option<String>,
    cancellation: Cancellation,
    run: Option<Run>,
    grounding: Grounding,
    updates: Receiver<Update>,
    partial: String,
    started: Instant,
    /// Where the summary goes, while the model writes it.
    summary: Option<usize>,
}

impl Pending {
    fn question(&self) -> Option<&str> {
        self.run
            .as_ref()
            .map(|run| run.offer.question.as_str())
            .or(self.ask.as_deref())
    }

    /// What the model wrote before it stopped, as a message for the chat.
    fn partial(&self) -> Option<Turn> {
        let text = self.partial.trim();
        (!text.is_empty()).then_some(())?;
        Some(self.message(self.question()?, text))
    }

    /// The reply for the chat. After a tool call it is about the project, so it offers only the
    /// steps of sections it cites (ModelResponder.cs:169).
    fn message(&self, question: &str, text: &str) -> Turn {
        let after_tools = self.run.as_ref().is_some_and(|run| run.steps() > 0);
        message(&self.grounding, question, text, after_tools)
    }
}

fn message(grounding: &Grounding, question: &str, text: &str, only_cited: bool) -> Turn {
    let answer = grounding.cite(text);
    let guides = grounding.guides(&answer, only_cited);
    Turn::message(question.to_owned(), answer).with_guides(guides)
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

impl LocalPanel {
    pub fn cancel(&mut self) {
        self.pinned.clear();
        self.offer_tools = false;
        self.sharing = Sharing::default();
        self.cancel_request();
        self.cancel_discovery();
        self.answer = None;
        self.status = None;
        self.manual_query = None;
        self.finished = None;
    }

    pub fn cancel_request(&mut self) {
        let pending = self.pending.take();
        let continuation = self.continuation.take();
        if pending.is_some() || continuation.is_some() {
            self.status = Some("Request cancelled.");
        }
    }

    /// End the request at the user's word and keep what the model wrote so far.
    fn stop(&mut self) {
        let partial = self.pending.as_ref().and_then(Pending::partial);
        self.cancel();
        self.status = Some(if partial.is_some() {
            "Stopped. The text so far stays in this chat."
        } else {
            "Request cancelled."
        });
        self.finished = partial;
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The skill steps of a request that just went out.
    pub fn take_attached(&mut self) -> Vec<Turn> {
        std::mem::take(&mut self.attached)
    }

    pub fn take_manual_query(&mut self) -> Option<String> {
        self.manual_query.take()
    }

    pub fn clear_question(&mut self) {
        self.cancel();
        self.question.clear();
    }

    /// Clear everything about the project. The connection is about this device and stays.
    pub fn reset(&mut self) {
        self.clear_question();
        // The last connection may still wait to reopen when a song opens at the start.
        self.step = self
            .step
            .filter(|step| *step == Step::Connect && self.link.connected());
        self.key_text.clear();
    }

    pub fn show_unsaved_answer(&mut self, answer: String) {
        self.answer = Some(answer);
        self.status = Some("This answer could not be added to the chat.");
    }

    /// Where a request goes, for the previews.
    pub fn destination(&self) -> String {
        let Some(model) = &self.model else {
            return String::new();
        };
        let address = model.server().address();
        match model.server().proxy() {
            Some(proxy) => format!("{address} through the proxy {proxy}"),
            None => address.to_string(),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        mode: Mode,
        context: Option<Context<'_>>,
        recording: bool,
        access: Access<'_>,
    ) -> Option<Reply> {
        self.poll_connection(ui.ctx(), recording);
        let target = context.as_ref().map(|context| context.target);
        if let Some(pending) = &self.pending
            && pending.target.is_some()
            && (pending.target != target || mode != Mode::Act || recording)
        {
            self.cancel();
            self.status = Some("The edit context changed. Send a fresh request.");
        }
        if let Some(pending) = &self.pending
            && pending.run.is_none()
            && pending.plain_script_context.as_deref() != access.script_context
        {
            self.cancel_request();
            self.status = Some("The focused script changed. Send a fresh request.");
        }
        let active = self
            .pending
            .as_ref()
            .and_then(|p| p.run.as_ref())
            .or(self.continuation.as_ref());
        if let Some(run) = active
            && let Err(reason) = run.offer.current(
                access.session,
                target.map(|t| t.track),
                access.device,
                access.scripts,
                access.script_context,
            )
        {
            self.cancel();
            self.status = Some(reason);
        }
        if self.enabled && !recording && self.continuation.as_ref().is_some_and(|run| run.send) {
            self.resume(target);
            ui.ctx().request_repaint();
        }
        egui::CollapsingHeader::new(loc("Assistant model"))
            .default_open(false)
            .show(ui, |ui| {
                if !self.enabled {
                    self.settings(ui, recording);
                } else {
                    self.connection(ui, recording);
                    if self.enabled {
                        if recording {
                            ui.label(theme::secondary(crate::settings::loc(
                                "Recording is active. Use manual search in Ask.",
                            )));
                        } else {
                            self.request_ui(ui, mode, context, access);
                        }
                    }
                }
                if mode == Mode::Ask
                    && !self.question.trim().is_empty()
                    && ui
                        .add(theme::quiet_button(crate::settings::loc(
                            "Search manual with this request",
                        )))
                        .clicked()
                {
                    self.manual_query = Some(self.question.clone());
                }
                if let Some(status) = self.status {
                    ui.label(theme::secondary(status));
                }
                if let Some(answer) = &self.answer {
                    egui::ScrollArea::vertical()
                        .id_salt("local-answer")
                        .max_height(160.0)
                        .show(ui, |ui| {
                            let _ = super::markdown::reply(ui, answer);
                        });
                }
            });
        self.finished
            .take()
            .map(Reply::Message)
            .or_else(|| self.poll())
    }

    fn waiting(&mut self, ui: &mut Ui) {
        let Some(pending) = &self.pending else {
            return;
        };
        if let Some(run) = &pending.run {
            run.progress(ui);
        }
        let partial = pending.partial.trim();
        if !partial.is_empty() {
            egui::ScrollArea::vertical()
                .id_salt("partial-reply")
                .max_height(160.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    // Links work once the reply is complete.
                    super::markdown::show(ui, &pending.grounding.cite(partial));
                });
        }
        let waited = pending.started.elapsed().as_secs();
        let stop = ui
            .horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(if pending.summary.is_some() {
                    format!(
                        "{} is summarizing the earlier messages · {waited} s",
                        self.name
                    )
                } else if partial.is_empty() {
                    format!("Waiting for {} · {waited} s", self.name)
                } else {
                    format!("{} is writing", self.name)
                });
                let label = if partial.is_empty() {
                    "Cancel request"
                } else {
                    "Stop writing"
                };
                ui.add(theme::quiet_button(label)).clicked()
            })
            .inner;
        if partial.is_empty() && waited >= 10 {
            ui.label(theme::secondary(loc(
                "The server may still be loading the model. This can take a few minutes.",
            )));
        }
        if stop {
            self.stop();
        }
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }

    /// Send the reviewed result and what the preview showed with it.
    fn resume(&mut self, target: Option<Target>) {
        if let Some(run) = self.continuation.take() {
            let draft = Draft {
                chat: run.chat,
                compaction: None,
                without_tools: None,
                grounding: run.grounding,
                skills: Vec::new(),
            };
            self.send_chat(target, None, draft, Some(run.offer), None);
        }
    }

    fn review_result(&mut self, ui: &mut Ui, target: Option<Target>) {
        let destination = self.destination();
        let Some(run) = &self.continuation else {
            return;
        };
        run.progress(ui);
        ui.label(if run.unsent_results().count() == 1 {
            format!("Review the result before sending it to {destination}.")
        } else {
            format!("Review the results before sending them to {destination}.")
        });
        egui::ScrollArea::vertical()
            .id_salt(("continue-preview", run.chat.steps()))
            .max_height(160.)
            .show(ui, |ui| {
                for result in run.unsent_results() {
                    ui.monospace(result);
                }
                ui.collapsing(loc("All messages and tools to send"), |ui| {
                    for message in run.chat.messages() {
                        ui.monospace(serde_json::to_string_pretty(message).unwrap());
                    }
                    run.offer.definitions(ui);
                });
            });
        if ui
            .add(theme::primary_button("Continue with result"))
            .clicked()
        {
            self.resume(target);
            ui.ctx().request_repaint();
        } else if ui.add(theme::quiet_button(loc("Stop here"))).clicked() {
            self.continuation = None;
            self.status = Some("Stopped. The result stays in this chat.");
        }
    }

    fn request_ui(
        &mut self,
        ui: &mut Ui,
        mode: Mode,
        context: Option<Context<'_>>,
        access: Access<'_>,
    ) {
        if self.pending.is_some() {
            return self.waiting(ui);
        }
        if self.continuation.is_some() {
            return self.review_result(ui, context.map(|c| c.target));
        }
        if access.chat_full && (mode == Mode::Ask || self.offer_tools) {
            ui.label(theme::secondary(crate::settings::loc(
                "Start a new chat to send another request.",
            )));
            return;
        }
        theme::text_edit(
            ui,
            egui::TextEdit::multiline(&mut self.question)
                .hint_text(crate::settings::loc("Your request"))
                .desired_rows(2)
                .char_limit(1_024),
        );
        let request = self.question.trim().to_owned();
        let target = context.as_ref().map(|c| c.target);
        let info = self.info();
        let offer = self.offer(ui, mode, target, &access, &request, info.tools);
        if access.previous.is_some() && (mode == Mode::Ask || offer.is_some()) {
            ui.checkbox(&mut self.include_earlier, loc("Include earlier messages"))
                .on_hover_text(loc("Let the model read this chat, as far as it fits. The preview shows what goes along."));
        }
        let Some(model) = self.model.clone() else {
            return;
        };
        let skills = if mode == Mode::Ask || offer.is_some() {
            self.choose_skills(ui, &request, access.history)
        } else {
            Vec::new()
        };
        let outgoing = if request.is_empty() {
            None
        } else {
            self.compose(
                &model,
                mode,
                context,
                &access,
                &request,
                offer.as_ref(),
                &skills,
                &info,
            )
        };
        let ready = match &outgoing {
            Some(outgoing) => {
                ui.label(theme::secondary(format!(
                    "Send shares this message with {}",
                    self.destination()
                )));
                if matches!(outgoing, Outgoing::Chat(draft) if draft.compaction.is_some()) {
                    ui.label(theme::secondary(
                        loc("Send makes two requests there: a summary of the oldest messages, then this one."),
                    ));
                }
                preview(ui, outgoing, offer.as_ref());
                true
            }
            None if !request.is_empty() && (mode == Mode::Ask || target.is_some()) => {
                ui.label(theme::secondary(loc(
                    "Shorten your request to send this message.",
                )));
                false
            }
            None => false,
        };
        if mode == Mode::Act && target.is_none() && offer.is_none() {
            ui.label(theme::secondary(if access.can_act {
                "Choose a target track, or offer tools to create one."
            } else {
                "Finish reviewing the current preview first."
            }));
        }
        let busy = model.is_busy();
        if busy {
            ui.label(theme::secondary(loc(
                "Waiting for the cancelled model request to end.",
            )));
        }
        if ui
            .add_enabled(!busy && ready, theme::primary_button("Send request"))
            .clicked()
            && let Some(outgoing) = outgoing
        {
            let script_context = access.script_context;
            match outgoing {
                Outgoing::Edit(target, prompt) => {
                    self.send_edit(model, target, prompt, script_context)
                }
                Outgoing::Chat(draft) => {
                    let ask = (mode == Mode::Ask).then_some(request);
                    self.send_chat(target, ask, *draft, offer, script_context);
                }
            }
            ui.ctx().request_repaint();
        }
    }

    fn offer(
        &mut self,
        ui: &mut Ui,
        mode: Mode,
        target: Option<Target>,
        access: &Access<'_>,
        request: &str,
        support: ToolSupport,
    ) -> Option<Offer> {
        let session = access.session.filter(|_| {
            !access.chat_full && (mode == Mode::Ask || target.is_some() || access.can_act)
        })?;
        if support == ToolSupport::No {
            self.offer_tools = false;
            ui.label(theme::secondary(loc(
                "This model cannot use tools. Choose another model to work with the project.",
            )));
        } else {
            ui.checkbox(&mut self.offer_tools, loc("Offer tools"))
                .on_hover_text(loc("Show built-in tools and choose which published tools to include. Review each call before it runs."));
        }
        if !self.offer_tools {
            self.sharing = Sharing::default();
            return None;
        }
        let published = Published::collect(access.scripts, session);
        published.choose(ui, mode, &mut self.sharing);
        (!request.is_empty()).then(|| {
            let mut offer = Offer::new(
                session,
                published.shared(&self.sharing),
                mode,
                target.map(|t| t.track),
                access.device,
                request,
                access.previous,
                &self.pinned,
            );
            offer.script_context = access.script_context.map(str::to_owned);
            offer
        })
    }

    /// Build the exact request that the preview shows and Send sends.
    #[expect(clippy::too_many_arguments, reason = "one call from the request form")]
    fn compose(
        &mut self,
        model: &ChatModel,
        mode: Mode,
        context: Option<Context<'_>>,
        access: &Access<'_>,
        request: &str,
        offer: Option<&Offer>,
        skills: &[SkillNote],
        info: &ModelInfo,
    ) -> Option<Outgoing> {
        let focused = |prompt: String| match access.script_context {
            Some(focus) => format!("{focus}\n\n{prompt}"),
            None => prompt,
        };
        let prompt = match (mode, &context) {
            (Mode::Ask, _) => request.to_owned(),
            (Mode::Act, Some(context)) if offer.is_none() => {
                let track = context.target.track;
                let prompt = focused(act_prompt(request, context.session, track)?);
                ChatModel::validate_prompt(&prompt).ok()?;
                return Some(Outgoing::Edit(context.target, prompt));
            }
            (Mode::Act, _) => {
                offer?;
                let selected = match &context {
                    Some(context) => {
                        let track = context.target.track;
                        let device = access.device.map_or_else(String::new, |device| {
                            format!(
                                " Use device {} for the selected device.",
                                device.address(track)
                            )
                        });
                        format!(
                            "Use trackId {} for the selected track.{device}",
                            serde_json::json!(track)
                        )
                    }
                    None => "No track is selected. Work on tracks you create.".into(),
                };
                format!(
                    "Use apply_edits for related mix changes. Answer in text when done. {selected} Request: {request}"
                )
            }
        };
        let prompt = focused(prompt);
        let context = info.context_tokens;
        let offered = offer.map(|_| mode);
        let tools: &[ToolDescriptor] = offer.map_or(&[], |offer| &offer.tools);
        let mut grounding = self.grounding.for_request(request, access.language).clone();
        let room =
            ChatModel::skill_chars(&grounding.instructions(offered), &prompt, tools, context);
        grounding.attach(skill_text(skills, room));
        let history = access.history.filter(|_| self.include_earlier);
        let earlier = history.map(|history| history.for_model());
        let mut chat = model
            .conversation(
                &grounding.instructions(offered),
                earlier.unwrap_or_default(),
                &prompt,
                context,
            )
            .ok()?;
        let compaction = chat.compaction(tools).zip(history).map(|(plan, history)| {
            let before = history.turn_of(plan.covers());
            Compact { plan, before }
        });
        chat.fit(tools);
        Some(Outgoing::Chat(Box::new(Draft {
            chat,
            compaction,
            // Act without tools is another request, a short edit of the selected track.
            without_tools: (offered == Some(Mode::Ask)).then(|| grounding.instructions(None)),
            grounding,
            skills: skills
                .iter()
                .filter(|skill| access.history.is_none_or(|chat| !chat.has_skill(&skill.id)))
                .map(|skill| Turn::skill(request.to_owned(), skill))
                .collect(),
        })))
    }

    fn send_edit(
        &mut self,
        model: ChatModel,
        target: Target,
        prompt: String,
        script_context: Option<&str>,
    ) {
        self.pinned.clear();
        self.start(
            |updates, cancellation| Pending {
                target: Some(target),
                plain_script_context: script_context.map(str::to_owned),
                run: None,
                ask: None,
                grounding: Grounding::default(),
                partial: String::new(),
                started: Instant::now(),
                summary: None,
                updates,
                cancellation,
            },
            move |cancel, _| model.reply(&prompt, cancel).map(ModelReply::Text),
        );
    }

    fn send_chat(
        &mut self,
        target: Option<Target>,
        ask: Option<String>,
        draft: Draft,
        offer: Option<Offer>,
        script_context: Option<&str>,
    ) {
        let Draft {
            chat,
            compaction,
            without_tools,
            grounding,
            skills,
        } = draft;
        self.pinned.clear();
        self.attached = skills;
        let summary = compaction.as_ref().map(|compact| compact.before);
        let tools = offer.as_ref().map(|o| o.tools.clone()).unwrap_or_default();
        let run = offer.map(|offer| Run::new(offer, chat.clone(), grounding.clone()));
        self.start(
            |updates, cancellation| Pending {
                target,
                plain_script_context: script_context.filter(|_| run.is_none()).map(str::to_owned),
                run,
                ask,
                grounding,
                partial: String::new(),
                started: Instant::now(),
                summary,
                updates,
                cancellation,
            },
            move |cancel, send| {
                let mut chat = chat;
                if let Some(Compact { plan, .. }) = compaction {
                    let summary = plan.summarise(cancel)?;
                    let summary = summary.map(|text| {
                        chat = plan.with_summary(&text, &tools);
                        (text, chat.clone())
                    });
                    let _ = send.send(Update::Summary(summary));
                }
                let mut on_text = |text: &str| {
                    let _ = send.send(Update::Text(text.to_owned()));
                };
                let reply = chat.reply(&tools, cancel, &mut on_text);
                if matches!(reply, Err(AssistantError::ToolsUnsupported))
                    && let Some(instructions) = without_tools
                {
                    let _ = send.send(Update::WithoutTools);
                    chat.set_instructions(&instructions);
                    return chat.reply(&[], cancel, &mut on_text);
                }
                reply
            },
        );
    }

    fn start(
        &mut self,
        pending: impl FnOnce(Receiver<Update>, Cancellation) -> Pending,
        ask: impl FnOnce(&Cancellation, &mpsc::Sender<Update>) -> Result<ModelReply, AssistantError>
        + Send
        + 'static,
    ) {
        let (send, updates) = mpsc::channel();
        let cancellation = Cancellation::default();
        let cancel = cancellation.clone();
        self.answer = None;
        self.status = None;
        let started = std::thread::Builder::new()
            .name("ndms-assistant-request".into())
            .spawn(move || {
                let result = ask(&cancel, &send);
                let _ = send.send(Update::Done(result));
            });
        if started.is_ok() {
            self.pending = Some(pending(updates, cancellation));
        } else {
            self.status = Some("Could not start the model request. Try again.");
        }
    }

    #[cfg(test)]
    pub(super) fn stage_reply(
        &mut self,
        target: Option<Target>,
        question: Option<&str>,
        result: Result<String, AssistantError>,
    ) -> Cancellation {
        let (send, updates) = mpsc::channel();
        send.send(Update::Done(result.map(ModelReply::Text)))
            .unwrap();
        let cancellation = Cancellation::default();
        self.pending = Some(Pending {
            target,
            run: None,
            plain_script_context: None,
            ask: question.map(str::to_owned),
            grounding: Grounding::default(),
            partial: String::new(),
            started: Instant::now(),
            summary: None,
            cancellation: cancellation.clone(),
            updates,
        });
        cancellation
    }

    fn poll(&mut self) -> Option<Reply> {
        let pending = self.pending.as_mut()?;
        let result = loop {
            match pending.updates.try_recv() {
                Ok(Update::Summary(summary)) => {
                    let before = pending.summary.take()?;
                    pending.started = Instant::now();
                    let Some((text, chat)) = summary else {
                        self.status = Some(
                            "The earlier messages could not be summarized. The oldest were left out.",
                        );
                        continue;
                    };
                    if let Some(run) = &mut pending.run {
                        run.chat = chat;
                    }
                    return Some(Reply::Summary(before, text));
                }
                Ok(Update::WithoutTools) => {
                    let run = pending.run.take()?;
                    pending.plain_script_context = run.offer.script_context;
                    self.status =
                        Some("This model cannot use tools, so the request went out without them.");
                    self.learn_tools(ToolSupport::No);
                    return None;
                }
                Ok(Update::Text(text)) => pending.partial.push_str(&text),
                Ok(Update::Done(result)) => break result,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => break Err(AssistantError::ModelUnavailable),
            }
        };
        let mut pending = self.pending.take()?;
        if result.is_ok()
            && let Some(model) = &mut self.model
        {
            model.set_patience(Patience::WARM);
        }
        match result {
            Ok(ModelReply::Tools { text, calls }) => {
                self.learn_tools(ToolSupport::Yes);
                let mut run = pending.run.take()?;
                run.chat.answered();
                let question = run.offer.question.clone();
                let words = (!text.trim().is_empty())
                    .then(|| message(&pending.grounding, &question, &text, true));
                run.take(text, calls);
                match run.next_call() {
                    Ok(call) => Some(Reply::Tool(words.map(Turn::before_tools), Box::new(call))),
                    Err(reason) => {
                        self.status = Some(reason);
                        words.map(Reply::Message)
                    }
                }
            }
            Ok(ModelReply::Text(answer)) => match pending.target {
                Some(target) if pending.run.is_none() => Some(Reply::Act(target, answer)),
                _ => Some(Reply::Message(
                    pending.message(pending.question()?, &answer),
                )),
            },
            Err(AssistantError::Cancelled) => None,
            Err(error) => {
                self.status = Some(reason(&error));
                if matches!(error, AssistantError::ToolsUnsupported) {
                    self.learn_tools(ToolSupport::No);
                }
                let partial = pending.partial();
                // Nothing came back, so the manual answers in the model's place.
                if partial.is_none() {
                    self.manual_query = pending.ask.take();
                }
                partial.map(Reply::Message)
            }
        }
    }
}

fn preview(ui: &mut Ui, outgoing: &Outgoing, offer: Option<&Offer>) {
    egui::ScrollArea::vertical()
        .id_salt("local-send-preview")
        .max_height(160.0)
        .show(ui, |ui| match outgoing {
            Outgoing::Edit(_, prompt) => {
                ui.monospace(prompt);
            }
            Outgoing::Chat(draft) => {
                let messages = draft.chat.messages();
                let text =
                    |message: &Value| message["content"].as_str().unwrap_or_default().to_owned();
                let list = |ui: &mut Ui, messages: &[Value]| {
                    for message in messages {
                        let who = match message["role"].as_str() {
                            Some("user") => "You",
                            Some("system") => "Summary",
                            _ => "Assistant",
                        };
                        ui.monospace(format!("{who}: {}", text(message)));
                    }
                };
                if let Some(request) = messages.last() {
                    ui.monospace(text(request));
                }
                ui.label(theme::secondary(loc("Instructions and manual sections")));
                if let Some(instructions) = messages.first() {
                    ui.monospace(text(instructions));
                }
                if let Some(Compact { plan, .. }) = &draft.compaction {
                    ui.label(theme::secondary(
                        loc("This chat is too long to send whole. The model first summarizes these messages"),
                    ));
                    if let Some((wish, earlier)) = plan.messages().split_last() {
                        list(ui, earlier);
                        ui.monospace(text(wish));
                    }
                    ui.label(theme::secondary(
                        loc("The request then goes out with that summary and the messages below. Without a summary, the newest messages that fit go along."),
                    ));
                    list(ui, plan.kept());
                } else if messages.len() > 2 {
                    ui.label(theme::secondary(loc("Earlier messages in this chat")));
                    list(ui, &messages[1..messages.len() - 1]);
                }
                if let Some(offer) = offer {
                    offer.definitions(ui);
                }
                if let Some(instructions) = &draft.without_tools {
                    ui.label(theme::secondary(
                        loc("If the server refuses the tools, the request goes out without them and with these instructions"),
                    ));
                    ui.monospace(instructions);
                }
            }
        });
}

/// What went wrong and what to do. The server's own words stay out: they may hold private paths.
fn reason(error: &AssistantError) -> &'static str {
    match error {
        AssistantError::ModelUnauthorized => {
            "The server did not accept the API key. Disconnect and check the key."
        }
        AssistantError::ModelNotFound => {
            "The server does not have this model. Disconnect and choose another."
        }
        AssistantError::ModelTimeout => "The model did not answer in time. Try again.",
        AssistantError::ToolsUnsupported => {
            "This model cannot use tools. Send the request again without them."
        }
        AssistantError::EmptyReply => "The model sent an empty reply. Try again.",
        AssistantError::InvalidModelResponse => {
            "The model sent a reply that NDMS could not read. Try again."
        }
        _ => "The model could not answer. Retry or search the manual in Ask.",
    }
}

#[cfg(test)]
mod retry_tests;

#[cfg(test)]
mod tool_tests;

#[cfg(test)]
mod connection_tests;
