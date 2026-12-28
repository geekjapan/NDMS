// SPDX-License-Identifier: AGPL-3.0-only

use std::net::SocketAddr;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{self, Ui};
use ndms_assistant::{AssistantError, Cancellation, LocalModel, LocalModelProtocol, act_prompt};
use ndms_session::{ProjectSession, Stamp, TrackId};

use super::{Mode, history::Turn};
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
pub(super) struct LocalPanel {
    protocol: LocalModelProtocol,
    address: String,
    name: String,
    discovery: Option<Discovery>,
    models: Vec<String>,
    question: String,
    enabled: bool,
    model: Option<LocalModel>,
    pending: Option<Pending>,
    answer: Option<String>,
    status: Option<&'static str>,
    manual_query: Option<String>,
}

pub(super) enum Reply {
    Ask(Turn),
    Act(Target, String),
}

struct Discovery {
    cancellation: Cancellation,
    response: Receiver<Result<Vec<String>, AssistantError>>,
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

struct Pending {
    target: Option<Target>,
    ask: Option<String>,
    cancellation: Cancellation,
    response: Receiver<Result<String, AssistantError>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

impl LocalPanel {
    pub fn cancel(&mut self) {
        self.cancel_request();
        self.cancel_discovery();
        self.answer = None;
        self.status = None;
        self.manual_query = None;
    }

    pub fn cancel_request(&mut self) {
        if self.pending.take().is_some() {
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
        chat_full: bool,
        script_context: Option<&str>,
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
                            ui.label(theme::secondary(
                                "Recording is active. Use manual search in Ask.",
                            ));
                        } else {
                            self.request_ui(ui, mode, context, chat_full, script_context);
                        }
                    }
                }
                if mode == Mode::Ask
                    && !self.question.trim().is_empty()
                    && ui
                        .add(theme::quiet_button("Search manual with this request"))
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
                            ui.label(answer);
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
                .on_hover_text("Request model names from this socket. No chat or project data is sent.")
                .clicked()
            {
                self.discover();
            }
            if !self.models.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt("local-model-list")
                    .max_height(120.0)
                    .show(ui, |ui| {
                        for model in &self.models {
                            if ui.selectable_label(self.name == *model, model).clicked() {
                                self.name.clone_from(model);
                            }
                        }
                    });
            }
            ui.label("Model name");
            theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.name).char_limit(128),
            );
        });
        if busy {
            ui.label(theme::secondary(
                "Waiting for the cancelled model request to end.",
            ));
        }
    }

    fn discover(&mut self) {
        let Ok(address) = self.address.trim().parse::<SocketAddr>() else {
            self.status = Some("Enter the server's numeric loopback socket.");
            return;
        };
        self.models.clear();
        self.status = None;
        let protocol = self.protocol;
        let cancellation = Cancellation::default();
        let request = cancellation.clone();
        let (send, response) = mpsc::channel();
        if std::thread::Builder::new()
            .name("ndms-model-discovery".into())
            .spawn(move || {
                let _ = send.send(protocol.discover(address, &request));
            })
            .is_ok()
        {
            self.discovery = Some(Discovery {
                cancellation,
                response,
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
        self.discovery = None;
        if cancelled {
            return;
        }
        self.status = match result {
            Ok(models) if models.is_empty() => Some(match self.protocol {
                LocalModelProtocol::OpenAi => {
                    "No models found. Load a model in your server, then list models again."
                }
                LocalModelProtocol::Ollama => {
                    "No models found. Install a model in Ollama, then list models again."
                }
            }),
            Ok(models) => {
                self.models = models;
                None
            }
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
        chat_full: bool,
        script_context: Option<&str>,
    ) {
        if self.pending.is_some() {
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
        if mode == Mode::Ask && chat_full {
            ui.label(theme::secondary(
                "Start a new chat to send another Ask request.",
            ));
            return;
        }
        theme::text_edit(
            ui,
            egui::TextEdit::multiline(&mut self.question)
                .hint_text("Your request")
                .desired_rows(2)
                .char_limit(1_024),
        );
        let request = self.question.trim();
        let submission = match (mode, context) {
            (Mode::Ask, _) => Some((None, ask_prompt(request, script_context))),
            (Mode::Act, Some(context)) => {
                act_prompt(request, context.session, context.target.track)
                    .map(|prompt| (Some(context.target), prompt))
            }
            (Mode::Act, _) => None,
        };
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
        {
            let ask = target.is_none().then(|| request.to_owned());
            self.send(target, prompt, ask);
            ui.ctx().request_repaint();
        }
    }

    fn send(&mut self, target: Option<Target>, prompt: String, ask: Option<String>) {
        let Some(model) = self.model.clone() else {
            return;
        };
        let (send, response) = mpsc::channel();
        let cancellation = Cancellation::default();
        let request = cancellation.clone();
        self.answer = None;
        self.status = None;
        if std::thread::Builder::new()
            .name("ndms-assistant-request".into())
            .spawn(move || {
                let _ = send.send(model.reply(&prompt, &request));
            })
            .is_ok()
        {
            self.pending = Some(Pending {
                target,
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
        send.send(result).unwrap();
        let cancellation = Cancellation::default();
        self.pending = Some(Pending {
            target,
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
        self.pending = None;
        match result {
            Ok(answer) => match target {
                Some(target) => Some(Reply::Act(target, answer)),
                None => ask.map(|question| Reply::Ask(Turn { question, answer })),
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

fn protocol_label(protocol: LocalModelProtocol) -> &'static str {
    match protocol {
        LocalModelProtocol::OpenAi => "OpenAI-compatible",
        LocalModelProtocol::Ollama => "Ollama",
    }
}

fn ask_prompt(request: &str, script_context: Option<&str>) -> String {
    match script_context {
        Some(context) => format!("{context}\n\n{request}"),
        None => request.to_owned(),
    }
}

#[cfg(test)]
mod retry_tests;
