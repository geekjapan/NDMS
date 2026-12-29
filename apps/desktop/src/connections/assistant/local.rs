// SPDX-License-Identifier: AGPL-3.0-only

use std::net::SocketAddr;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{self, Ui};
use ndms_assistant::{
    AssistantError, Cancellation, LocalConversation, LocalModel, LocalModelInfo,
    LocalModelProtocol, ModelReply, act_prompt,
};
use ndms_session::{ProjectSession, Stamp, TrackId};

use super::{
    Mode,
    history::Turn,
    tools::{Call, Offer, Published, Run, Sharing},
};
use crate::theme;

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
}

#[derive(Default)]
pub(super) struct LocalPanel {
    protocol: LocalModelProtocol,
    address: String,
    name: String,
    discovery: Option<Discovery>,
    models: Vec<LocalModelInfo>,
    question: String,
    enabled: bool,
    offer_tools: bool,
    sharing: Sharing,
    pub(super) pinned: Vec<String>,
    model: Option<LocalModel>,
    pending: Option<Pending>,
    pub(super) continuation: Option<Run>,
    answer: Option<String>,
    status: Option<&'static str>,
    manual_query: Option<String>,
}

pub(super) enum Reply {
    Message(Turn),
    Act(Target, String),
    Tool(Box<Call>),
}

struct Discovery {
    cancellation: Cancellation,
    response: Receiver<Result<DiscoveryResult, AssistantError>>,
    details: bool,
}

enum DiscoveryResult {
    List(Vec<LocalModelInfo>),
    Details(LocalModelInfo),
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

struct Pending {
    target: Option<Target>,
    ask: Option<String>,
    plain_script_context: Option<String>,
    cancellation: Cancellation,
    run: Option<Run>,
    response: Receiver<Result<ModelReply, AssistantError>>,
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
    }

    pub fn cancel_request(&mut self) {
        let pending = self.pending.take();
        let continuation = self.continuation.take();
        if pending.is_some() || continuation.is_some() {
            self.status = Some("Request cancelled.");
        }
    }

    pub fn cancel_discovery(&self) {
        if let Some(discovery) = &self.discovery {
            discovery.cancellation.cancel();
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn take_manual_query(&mut self) -> Option<String> {
        self.manual_query.take()
    }

    pub fn clear_question(&mut self) {
        self.cancel();
        self.question.clear();
    }

    pub fn reset(&mut self) {
        self.clear_question();
        self.enabled = false;
        self.models.clear();
    }

    pub fn show_unsaved_answer(&mut self, answer: String) {
        self.answer = Some(answer);
        self.status = Some("This answer could not be added to the chat.");
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        mode: Mode,
        context: Option<Context<'_>>,
        recording: bool,
        access: Access<'_>,
    ) -> Option<Reply> {
        self.poll_discovery();
        if self.discovery.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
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
        egui::CollapsingHeader::new("Local model")
            .default_open(false)
            .show(ui, |ui| {
                if !self.enabled {
                    self.settings(ui, recording);
                    if ui.add(theme::quiet_button("Enable local model")).clicked() {
                        self.enable();
                    }
                } else {
                    ui.horizontal(|ui| {
                        ui.label(format!("{} at {}", self.name, self.address));
                        if ui.add(theme::quiet_button("Disconnect")).clicked() {
                            self.cancel();
                            self.enabled = false;
                        }
                    });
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
        self.poll()
    }

    fn settings(&mut self, ui: &mut Ui, recording: bool) {
        let busy = self.model.as_ref().is_some_and(LocalModel::is_busy);
        ui.add_enabled_ui(!busy, |ui| {
            let protocol = self.protocol;
            egui::ComboBox::from_id_salt("local-model-protocol")
                .selected_text(protocol_label(protocol))
                .show_ui(ui, |ui| {
                    for protocol in [LocalModelProtocol::OpenAi, LocalModelProtocol::Ollama] {
                        ui.selectable_value(&mut self.protocol, protocol, protocol_label(protocol));
                    }
                });
            let (hint, setup) = match self.protocol {
                LocalModelProtocol::OpenAi => (
                    "127.0.0.1:1234",
                    "Start an OpenAI-compatible server on this computer and load a model. Enter its numeric loopback socket.",
                ),
                LocalModelProtocol::Ollama => (
                    "127.0.0.1:11434",
                    "Start Ollama on this computer and install a model there. Enter its numeric loopback socket.",
                ),
            };
            ui.label(theme::secondary(setup));
            ui.label("Loopback socket");
            let address = theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.address)
                    .hint_text(hint)
                    .char_limit(96),
            );
            if address.changed() || self.protocol != protocol {
                self.cancel_discovery();
                self.models.clear();
                self.status = None;
            }
            if let Some(discovery) = &self.discovery {
                let cancelled = discovery.cancellation.is_cancelled();
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    if cancelled {
                        ui.label("Waiting for model discovery to finish.");
                    } else if ui.add(theme::quiet_button("Cancel model discovery")).clicked() {
                        self.cancel_discovery();
                        self.status = Some("Model discovery cancelled.");
                    }
                });
            } else if ui
                .add_enabled(!recording, theme::quiet_button("List models"))
                .on_hover_text("Request model names and available details from this socket. No chat or project data is sent.")
                .clicked()
            {
                self.discover(false);
            }
            if !self.models.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt("local-model-list")
                    .max_height(120.0)
                    .show(ui, |ui| {
                        for model in &self.models {
                            let selected = self.name == model.name;
                            if ui
                                .add(egui::Button::selectable(selected, &model.name).wrap())
                                .clicked() && !selected
                            {
                                self.cancel_details();
                                self.name.clone_from(&model.name);
                            }
                            let size = model.size_bytes.map_or_else(|| "unknown".into(), model_size);
                            let quantization = model.quantization.as_deref().unwrap_or("unknown");
                            let context = model.context_tokens.map_or_else(
                                || "unknown".into(),
                                |tokens| format!("{tokens} tokens"),
                            );
                            ui.add(egui::Label::new(theme::secondary(format!(
                                "Size {size} · Quantization {quantization} · Context {context}"
                            ))).wrap());
                        }
                    });
            }
            ui.label("Model name");
            if theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.name).char_limit(128),
            ).changed() {
                self.cancel_details();
            }
            if self.discovery.is_none()
                && self.models.iter().any(|model| model.name == self.name)
                && ui.add_enabled(!recording, theme::quiet_button("Get model details"))
                    .on_hover_text(match self.protocol {
                        LocalModelProtocol::OpenAi => "Request the LM Studio model list from this socket.",
                        LocalModelProtocol::Ollama => "Send the selected model name to Ollama for its details.",
                    })
                    .clicked()
            {
                self.discover(true);
            }
        });
        if busy {
            ui.label(theme::secondary(
                "Waiting for the cancelled model request to end.",
            ));
        }
    }

    fn cancel_details(&self) {
        if self
            .discovery
            .as_ref()
            .is_some_and(|discovery| discovery.details)
        {
            self.cancel_discovery();
        }
    }

    fn discover(&mut self, details: bool) {
        let Ok(address) = self.address.trim().parse::<SocketAddr>() else {
            self.status = Some("Enter the server's numeric loopback socket.");
            return;
        };
        let name = if details {
            Some(self.name.clone())
        } else {
            self.models.clear();
            None
        };
        self.status = None;
        let protocol = self.protocol;
        let cancellation = Cancellation::default();
        let request = cancellation.clone();
        let (send, response) = mpsc::channel();
        if std::thread::Builder::new()
            .name("ndms-model-discovery".into())
            .spawn(move || {
                let result = match name {
                    Some(name) => protocol
                        .describe_info(address, &name, &request)
                        .map(DiscoveryResult::Details),
                    None => protocol
                        .discover_info(address, &request)
                        .map(DiscoveryResult::List),
                };
                let _ = send.send(result);
            })
            .is_ok()
        {
            self.discovery = Some(Discovery {
                cancellation,
                response,
                details,
            });
        } else {
            self.status = Some("Could not start model discovery. Try again.");
        }
    }

    fn poll_discovery(&mut self) {
        let Some(discovery) = &self.discovery else {
            return;
        };
        let result = match discovery.response.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(AssistantError::ModelUnavailable),
        };
        let cancelled = discovery.cancellation.is_cancelled();
        let details = discovery.details;
        self.discovery = None;
        if cancelled {
            return;
        }
        self.status = match result {
            Ok(DiscoveryResult::List(models)) if models.is_empty() => Some(match self.protocol {
                LocalModelProtocol::OpenAi => {
                    "No models found. Load a model in your server, then list models again."
                }
                LocalModelProtocol::Ollama => {
                    "No models found. Install a model in Ollama, then list models again."
                }
            }),
            Ok(DiscoveryResult::List(models)) => {
                self.models = models;
                None
            }
            Ok(DiscoveryResult::Details(info)) => {
                if let Some(model) = self.models.iter_mut().find(|model| model.name == info.name) {
                    let has_details = info.size_bytes.is_some()
                        || info.quantization.is_some()
                        || info.context_tokens.is_some();
                    model.size_bytes = info.size_bytes.or(model.size_bytes);
                    model.quantization = info.quantization.or(model.quantization.take());
                    model.context_tokens = info.context_tokens.or(model.context_tokens);
                    (!has_details).then_some("Additional model details are unavailable.")
                } else {
                    None
                }
            }
            Err(_) if details => Some("Additional model details are unavailable."),
            Err(AssistantError::InvalidModel) => {
                Some("Enter the server's numeric loopback socket.")
            }
            Err(_) => {
                Some("Could not list models. Check the server and protocol, or enter a model name.")
            }
        };
    }

    fn enable(&mut self) {
        if self.model.as_ref().is_some_and(LocalModel::is_busy) {
            return;
        }
        let connection = self
            .address
            .trim()
            .parse::<SocketAddr>()
            .ok()
            .and_then(|address| self.protocol.model(address, self.name.trim()).ok());
        match connection {
            Some(model) => {
                self.cancel_discovery();
                self.model = Some(model);
                self.enabled = true;
                self.status = None;
            }
            None => self.status = Some("Enter a numeric loopback socket and model name."),
        }
    }

    fn request_ui(
        &mut self,
        ui: &mut Ui,
        mode: Mode,
        context: Option<Context<'_>>,
        access: Access<'_>,
    ) {
        if let Some(pending) = &self.pending {
            if let Some(run) = &pending.run {
                run.progress(ui);
            }
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Waiting for the local model");
                if ui.add(theme::quiet_button("Cancel request")).clicked() {
                    self.cancel();
                    self.status = Some("Request cancelled.");
                }
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
            return;
        }
        if let Some(run) = &self.continuation {
            run.progress(ui);
            ui.label("Review the result before sending it to this local model.");
            egui::ScrollArea::vertical()
                .id_salt(("continue-preview", run.chat.steps()))
                .max_height(160.)
                .show(ui, |ui| {
                    let messages = run.chat.messages();
                    if let Some(result) = messages.last().and_then(|m| m["content"].as_str()) {
                        ui.monospace(result);
                    }
                    ui.collapsing("All messages and tools to send", |ui| {
                        for message in messages {
                            ui.monospace(serde_json::to_string_pretty(message).unwrap());
                        }
                        run.offer.definitions(ui);
                    });
                });
            if ui
                .add(theme::primary_button("Continue with result"))
                .clicked()
            {
                let run = self.continuation.take().unwrap();
                self.send(
                    context.map(|c| c.target),
                    None,
                    run.chat,
                    Some(run.offer),
                    None,
                );
                ui.ctx().request_repaint();
            } else if ui.add(theme::quiet_button("Stop here")).clicked() {
                self.continuation = None;
                self.status = Some("Stopped. The result stays in this chat.");
            }
            return;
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
        let request = self.question.trim();
        let target = context.as_ref().map(|c| c.target);
        let can_offer = !access.chat_full && (mode == Mode::Ask || target.is_some());
        let offer = access.session.filter(|_| can_offer).and_then(|session| {
            ui.checkbox(&mut self.offer_tools, "Offer tools")
                .on_hover_text("Show built-in tools and choose which published tools to include. Review each call before it runs.");
            if !self.offer_tools {
                self.sharing = Sharing::default();
                return None;
            }
            let published = Published::collect(access.scripts, session);
            published.choose(ui,mode,&mut self.sharing);
            (!request.is_empty()).then(|| {
                let mut offer = Offer::new(
                    session,
                    published.shared(&self.sharing),
                    target.map(|t| t.track),
                    access.device,
                    request,
                    access.previous,
                    &self.pinned,
                );
                offer.script_context = access.script_context.map(str::to_owned);
                offer
            })
        });
        let submission = match (mode, context) {
            (Mode::Ask, _) => Some((None, request.to_owned())),
            (Mode::Act, Some(context)) if offer.is_some() => {
                let track = context.target.track;
                let device = access
                    .device
                    .map(|device| {
                        format!(
                            " Use device {} for the selected device.",
                            device.address(track)
                        )
                    })
                    .unwrap_or_default();
                let prompt = format!(
                    "Propose one tool call at a time. Use apply_edits for related mix changes. Answer in text when done. Use trackId {} for the selected track.{device} Request: {request}",
                    serde_json::json!(track)
                );
                Some((Some(context.target), prompt))
            }
            (Mode::Act, Some(context)) => {
                act_prompt(request, context.session, context.target.track)
                    .map(|prompt| (Some(context.target), prompt))
            }
            (Mode::Act, _) => None,
        }.map(|(target, prompt)| {
            let prompt = match access.script_context {
                Some(focus) => format!("{focus}\n\n{prompt}"),
                None => prompt,
            };
            (target, prompt)
        });
        let ready = match &submission {
            Some((_, prompt)) if !request.is_empty() => {
                ui.label(theme::secondary(
                    "Message that Send will share with the loopback server",
                ));
                egui::ScrollArea::vertical()
                    .id_salt("local-send-preview")
                    .max_height(125.0)
                    .show(ui, |ui| {
                        ui.monospace(prompt);
                        if let Some(offer) = &offer {
                            offer.definitions(ui);
                        }
                    });
                if LocalModel::validate_prompt(prompt).is_err() {
                    ui.label(theme::secondary(
                        "Shorten your request to send this message.",
                    ));
                    false
                } else {
                    true
                }
            }
            _ => false,
        };
        if submission.is_none() && mode == Mode::Act {
            ui.label(theme::secondary(
                "Choose a target track or finish reviewing the current preview.",
            ));
        }

        let busy = self.model.as_ref().is_some_and(LocalModel::is_busy);
        if busy {
            ui.label(theme::secondary(
                "Waiting for the cancelled model request to end.",
            ));
        }
        if ui
            .add_enabled(!busy && ready, theme::primary_button("Send to local model"))
            .clicked()
            && let Some((target, prompt)) = submission
            && let Some(model) = &self.model
            && let Ok(chat) = model.conversation(&prompt)
        {
            let ask = target.is_none().then(|| request.to_owned());
            self.send(target, ask, chat, offer, access.script_context);
            ui.ctx().request_repaint();
        }
    }

    fn send(
        &mut self,
        target: Option<Target>,
        ask: Option<String>,
        chat: LocalConversation,
        offer: Option<Offer>,
        script_context: Option<&str>,
    ) {
        let (send, response) = mpsc::channel();
        let cancellation = Cancellation::default();
        let request = cancellation.clone();
        self.answer = None;
        self.status = None;
        let tools = offer.as_ref().map(|o| o.tools.clone()).unwrap_or_default();
        self.pinned.clear();
        let run = offer.map(|offer| Run {
            offer,
            chat: chat.clone(),
        });
        if std::thread::Builder::new()
            .name("ndms-assistant-request".into())
            .spawn(move || {
                let _ = send.send(chat.reply(&tools, &request));
            })
            .is_ok()
        {
            self.pending = Some(Pending {
                target,
                plain_script_context: script_context.filter(|_| run.is_none()).map(str::to_owned),
                run,
                ask,
                response,
                cancellation,
            });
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
        let (send, response) = mpsc::channel();
        send.send(result.map(ModelReply::Text)).unwrap();
        let cancellation = Cancellation::default();
        self.pending = Some(Pending {
            target,
            run: None,
            plain_script_context: None,
            ask: question.map(str::to_owned),
            cancellation: cancellation.clone(),
            response,
        });
        cancellation
    }

    fn poll(&mut self) -> Option<Reply> {
        let pending = self.pending.as_mut()?;
        let result = match pending.response.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(AssistantError::ModelUnavailable),
        };
        let target = pending.target;
        let ask = pending.ask.take();
        let run = pending.run.take();
        self.pending = None;
        match result {
            Ok(ModelReply::ToolCall {
                id,
                name,
                arguments,
            }) => run?
                .proposal(id, &name, arguments)
                .map(|call| Reply::Tool(Box::new(call))),
            Ok(ModelReply::Text(answer)) if run.is_some() => {
                Some(Reply::Message(Turn::message(run?.offer.question, answer)))
            }
            Ok(ModelReply::Text(answer)) => match target {
                Some(target) => Some(Reply::Act(target, answer)),
                None => ask.map(|question| Reply::Message(Turn::message(question, answer))),
            },
            Err(AssistantError::Cancelled) => None,
            Err(_) => {
                self.status =
                    Some("The local model could not answer. Retry or search the manual in Ask.");
                None
            }
        }
    }
}

fn model_size(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = MIB * 1024;
    match bytes {
        GIB.. => format!("{:.1} GiB", bytes as f64 / GIB as f64),
        MIB.. => format!("{:.1} MiB", bytes as f64 / MIB as f64),
        _ => format!("{bytes} B"),
    }
}

fn protocol_label(protocol: LocalModelProtocol) -> &'static str {
    match protocol {
        LocalModelProtocol::OpenAi => "OpenAI-compatible",
        LocalModelProtocol::Ollama => "Ollama",
    }
}

#[cfg(test)]
mod retry_tests;

#[cfg(test)]
mod tool_tests;
