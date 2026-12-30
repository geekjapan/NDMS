// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PreferencesWindow.Assistant, Copyright (c) 2026 Nota DAW Team and contributors.
// See AUTHORS.

//! Choosing a model server: address, permission, API key and model.

use crate::settings::loc;
use ndms_assistant::ApiKey;

use super::*;

/// A long list gets a filter.
const FILTER_FROM: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    List,
    Details,
    /// Use the chosen model. This contacts no server.
    Connect,
}

pub(super) struct Discovery {
    cancellation: Cancellation,
    response: Receiver<Result<Found, AssistantError>>,
    details: bool,
}

enum Found {
    List(Vec<ModelInfo>),
    Details(ModelInfo),
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

impl LocalPanel {
    pub fn open(state: Option<&std::path::Path>) -> Self {
        let mut panel = Self::default();
        if let Some(state) = state {
            panel.link = Link::open(state);
            panel.skills = Skills::new(crate::downloads::skill_source(state));
            panel.protocol = panel.link.protocol();
            panel.recall();
            panel.step = panel.link.connected().then_some(Step::Connect);
        }
        panel
    }

    #[cfg(test)]
    pub fn use_vaults(&mut self, vaults: link::Vaults) {
        self.link.use_vaults(vaults);
    }

    /// Show the last address and model of the chosen protocol.
    fn recall(&mut self) {
        let server = self.link.server(self.protocol);
        self.address.clone_from(&server.address);
        self.name.clone_from(&server.model);
        self.models = if server.model.is_empty() {
            Vec::new()
        } else {
            vec![server.info()]
        };
    }

    fn typed_address(&self) -> Option<ModelAddress> {
        ModelAddress::parse(&self.address, self.protocol).ok()
    }

    pub(super) fn info(&self) -> ModelInfo {
        self.models
            .iter()
            .find(|model| model.name == self.name)
            .cloned()
            .unwrap_or_else(|| ModelInfo {
                name: self.name.clone(),
                ..ModelInfo::default()
            })
    }

    pub(super) fn learn_tools(&mut self, tools: ToolSupport) {
        let mut info = self.info();
        if info.tools == tools {
            return;
        }
        info.tools = tools;
        if tools == ToolSupport::No {
            self.offer_tools = false;
        }
        self.keep_info(info);
        self.remember();
    }

    fn keep_info(&mut self, info: ModelInfo) {
        match self.models.iter_mut().find(|model| model.name == info.name) {
            Some(model) => *model = info,
            None => self.models.push(info),
        }
    }

    fn remember(&mut self) {
        if let Some(address) = self.typed_address() {
            let info = self.info();
            let status = self
                .link
                .remember(self.protocol, &address, &info, self.enabled);
            self.status = status.or(self.status);
        }
    }

    pub fn cancel_discovery(&self) {
        if let Some(discovery) = &self.discovery {
            discovery.cancellation.cancel();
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

    pub(super) fn poll_connection(&mut self, ctx: &egui::Context, recording: bool) {
        self.poll_discovery();
        if let Some(status) = self.link.poll() {
            self.status = Some(status);
        }
        if !recording {
            self.advance();
        }
        if self.discovery.is_some() || self.link.working() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    pub(super) fn begin(&mut self, step: Step) {
        self.status = None;
        // A key left in the field is meant for this server.
        if !self.key_text.trim().is_empty()
            && let Some(address) = self.typed_address()
        {
            self.take_key(&address);
        }
        self.step = Some(step);
        self.advance();
    }

    /// Take the step the user asked for once the server is allowed and its key is read.
    fn advance(&mut self) {
        let Some(step) = self.step else {
            return;
        };
        let Some(address) = self.typed_address() else {
            self.step = None;
            self.status = Some(
                "Enter the server's address, such as localhost:1234 or https://models.example.",
            );
            return;
        };
        if self.link.working() {
            return;
        }
        if !self.link.allowed(&address) {
            return;
        }
        if self.link.locked(&address) {
            self.link.unlock(&address);
            return;
        }
        let key = self.link.key(&address).map(|key| key.value.clone());
        self.step = None;
        let Ok(server) = ModelServer::new(self.protocol, address.clone(), key, true) else {
            return;
        };
        let server = server.with_network(self.link.network().clone());
        match step {
            Step::List => self.discover(server, false),
            Step::Details => self.discover(server, true),
            Step::Connect => {
                if self.model.as_ref().is_some_and(ChatModel::is_busy) {
                    return;
                }
                self.name = self.name.trim().to_owned();
                let Ok(model) = server.model(&self.name) else {
                    self.status = Some("Choose a model or enter its name.");
                    return;
                };
                self.cancel_discovery();
                self.model = Some(model);
                self.enabled = true;
                // A chat may hold results that were only meant for another server.
                self.include_earlier = false;
                self.remember();
            }
        }
    }

    pub(super) fn settings(&mut self, ui: &mut Ui, recording: bool) {
        if self.link.unreadable() {
            ui.label(theme::secondary(loc(
                "The saved model connection could not be read. Changes last until NDMS closes.",
            )));
        }
        let busy = self.model.as_ref().is_some_and(ChatModel::is_busy);
        ui.add_enabled_ui(!busy, |ui| {
            let protocol = self.protocol;
            egui::ComboBox::from_id_salt("local-model-protocol")
                .selected_text(protocol_label(protocol))
                .show_ui(ui, |ui| {
                    for protocol in [ModelProtocol::OpenAi, ModelProtocol::Ollama] {
                        ui.selectable_value(&mut self.protocol, protocol, protocol_label(protocol));
                    }
                });
            let (hint, setup) = match self.protocol {
                ModelProtocol::OpenAi => (
                    "127.0.0.1:1234",
                    "Start an OpenAI-compatible server and load a model, or enter the address of a hosted one.",
                ),
                ModelProtocol::Ollama => (
                    "127.0.0.1:11434",
                    "Start Ollama and install a model there.",
                ),
            };
            ui.label(theme::secondary(setup));
            ui.label(loc("Server address"));
            let address = theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.address)
                    .hint_text(hint)
                    .char_limit(512),
            );
            if self.protocol != protocol {
                self.recall();
            }
            if address.changed() || self.protocol != protocol {
                self.cancel_discovery();
                if address.changed() {
                    self.models.clear();
                }
                self.step = None;
                self.status = None;
                self.key_text.clear();
            }
            if let Some(address) = self.typed_address() {
                self.server_ui(ui, &address);
            }
            self.list_ui(ui, recording);
            ui.label(loc("Model name"));
            if theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.name).char_limit(128),
            )
            .changed()
            {
                self.cancel_details();
            }
            if self.models.iter().any(|model| model.name == self.name) {
                self.details_ui(ui, recording);
            }
            if ui
                .add_enabled(!recording && !self.link.working(), theme::primary_button("Connect"))
                .on_hover_text(loc("Use this model. Nothing is sent until you send a request."))
                .clicked()
            {
                self.begin(Step::Connect);
            }
        });
        if busy {
            ui.label(theme::secondary(loc(
                "Waiting for the cancelled model request to end.",
            )));
        }
    }

    /// The same connection on its page in Settings (PreferencesWindow.Assistant.cs). Nota
    /// connects by itself when the page opens. Here nothing is sent before the user asks.
    pub(in crate::connections::assistant) fn page(
        &mut self,
        ui: &mut Ui,
        recording: bool,
        language: crate::settings::Language,
    ) {
        self.poll_connection(ui.ctx(), recording);
        if self.enabled {
            self.connection(ui, recording);
        } else {
            ui.label(theme::secondary(language.text(
                "The Assistant answers by quoting the manual. Connect a model server — Ollama, LM Studio or any OpenAI-compatible one — to get written answers.",
            )));
            self.settings(ui, recording);
        }
        if let Some(status) = self.status {
            ui.label(theme::secondary(status));
        }
    }

    /// Where the server is, the permission it needs and its API key.
    fn server_ui(&mut self, ui: &mut Ui, address: &ModelAddress) {
        if address.on_this_computer() {
            ui.label(theme::secondary(loc("On this computer")));
        } else {
            ui.label(theme::strong(loc("On another computer"), 13.0));
            if address.unencrypted_remote() {
                ui.colored_label(
                    theme::color(theme::DANGER),
                    loc("This address uses HTTP without encryption. Others on the network can read your messages and the API key."),
                );
            }
            if let Some(proxy) = self.link.proxy(address) {
                ui.label(theme::secondary(format!(
                    "Requests go through the proxy {proxy}, which this system's environment names."
                )));
            }
            if self.link.allowed(address) {
                if ui
                    .add(theme::quiet_button(loc("Stop allowing this server")))
                    .clicked()
                {
                    self.step = None;
                    self.status = self.link.allow(address, false);
                }
            } else if self.step.is_some() {
                self.permission_ui(ui, address);
            }
        }
        let working = self.link.working();
        if self.link.key(address).is_some() || self.link.locked(address) {
            ui.horizontal_wrapped(|ui| {
                ui.label(match self.link.key(address) {
                    Some(key) if key.saved => {
                        format!(
                            "API key {} · In the system's password store",
                            key.value.hint()
                        )
                    }
                    Some(key) => format!("API key {} · Until NDMS closes", key.value.hint()),
                    None => "API key in the system's password store".into(),
                });
                if ui
                    .add_enabled(!working, theme::quiet_button(loc("Forget API key")))
                    .clicked()
                {
                    self.link.forget_key(address);
                    self.status = None;
                }
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.key_text)
                    .password(true)
                    .hint_text(loc("API key, if the server needs one"))
                    .char_limit(1024),
            );
            if ui
                .add_enabled(
                    !working && !self.key_text.trim().is_empty(),
                    theme::quiet_button(loc("Save API key")),
                )
                .on_hover_text(loc(
                    "Keep the key in this system's password store. It goes only to this server.",
                ))
                .clicked()
            {
                self.take_key(address);
            }
        });
    }

    fn take_key(&mut self, address: &ModelAddress) {
        self.status = match ApiKey::parse(&std::mem::take(&mut self.key_text)) {
            Ok(key) => {
                self.link.save_key(address, key);
                None
            }
            Err(_) => Some("This is not an API key. Paste it again."),
        };
    }

    fn permission_ui(&mut self, ui: &mut Ui, address: &ModelAddress) {
        theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let origin = address.origin();
            ui.label(theme::strong(
                match self.link.proxy(address) {
                    Some(proxy) => format!("Allow {origin} through the proxy {proxy}?"),
                    None => format!("Allow {origin}?"),
                },
                14.0,
            ));
            ui.label(if self.link.key(address).is_some() || self.link.locked(address) {
                "NDMS will contact this server with your API key. Requests and results go there only after you review and send them."
            } else {
                "NDMS will contact this server. Requests and results go there only after you review and send them."
            });
            ui.horizontal_wrapped(|ui| {
                if ui.add(theme::primary_button("Allow this server")).clicked() {
                    self.status = self.link.allow(address, true);
                    self.advance();
                } else if ui.add(theme::quiet_button(loc("Do not allow"))).clicked() {
                    self.step = None;
                }
            });
        });
    }

    fn details_ui(&mut self, ui: &mut Ui, recording: bool) {
        if self.discovery.is_none()
            && ui
                .add_enabled(
                    !recording && !self.link.working(),
                    theme::quiet_button(loc("Get model details")),
                )
                .on_hover_text(match self.protocol {
                    ModelProtocol::OpenAi => "Request the LM Studio model list from this server.",
                    ModelProtocol::Ollama => {
                        "Send the selected model name to Ollama for its details."
                    }
                })
                .clicked()
        {
            self.begin(Step::Details);
        }
    }

    fn list_ui(&mut self, ui: &mut Ui, recording: bool) {
        if let Some(discovery) = &self.discovery {
            let cancelled = discovery.cancellation.is_cancelled();
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                if cancelled {
                    ui.label(loc("Waiting for model discovery to finish."));
                } else if ui.add(theme::quiet_button(loc("Cancel model discovery"))).clicked() {
                    self.cancel_discovery();
                    self.status = Some("Model discovery cancelled.");
                }
            });
        } else if ui
            .add_enabled(!recording && !self.link.working(), theme::quiet_button(loc("List models")))
            .on_hover_text(loc("Request model names and available details from this server. No chat or project data is sent."))
            .clicked()
        {
            self.begin(Step::List);
        }
        if let Some(name) = self.pick_model(ui, true) {
            self.cancel_details();
            self.name = name;
        }
    }

    /// The listed models, filtered when there are many. Returns the one the user picked.
    fn pick_model(&mut self, ui: &mut Ui, details: bool) -> Option<String> {
        if self.models.is_empty() {
            return None;
        }
        if self.models.len() >= FILTER_FROM {
            theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text(loc("Filter models"))
                    .char_limit(64),
            );
        }
        let wanted = if self.models.len() >= FILTER_FROM {
            self.filter.to_lowercase()
        } else {
            String::new()
        };
        let matches = |model: &&ModelInfo| {
            let name = model.name.to_lowercase();
            wanted.split_whitespace().all(|word| name.contains(word))
        };
        let mut picked = None;
        let mut shown = false;
        egui::ScrollArea::vertical()
            .id_salt("local-model-list")
            .max_height(120.0)
            .show(ui, |ui| {
                for model in self.models.iter().filter(matches) {
                    shown = true;
                    let selected = self.name == model.name;
                    if ui
                        .add(egui::Button::selectable(selected, &model.name).wrap())
                        .clicked()
                        && !selected
                    {
                        picked = Some(model.name.clone());
                    }
                    if details {
                        ui.add(egui::Label::new(theme::secondary(describe(model))).wrap());
                    }
                }
            });
        if !shown {
            ui.label(theme::secondary(loc("No model matches this filter.")));
        }
        picked
    }

    /// The open connection: what answers, where it is, and a way to change it.
    pub(super) fn connection(&mut self, ui: &mut Ui, recording: bool) {
        let remote = self
            .model
            .as_ref()
            .is_some_and(|model| !model.server().address().on_this_computer());
        let idle = self.pending.is_none()
            && self.continuation.is_none()
            && !self.model.as_ref().is_some_and(ChatModel::is_busy);
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} at {}", self.name, self.address));
            if remote {
                ui.label(theme::strong(loc("On another computer"), 13.0));
            }
            if ui.add(theme::quiet_button(loc("Disconnect"))).clicked() {
                self.cancel();
                self.enabled = false;
                self.status = self.link.disconnect();
            }
        });
        if self.enabled && !self.models.is_empty() && !recording {
            let picked = ui
                .add_enabled_ui(idle, |ui| {
                    ui.collapsing(loc("Change model"), |ui| {
                        let picked = self.pick_model(ui, true);
                        self.details_ui(ui, recording);
                        picked
                    })
                    .body_returned
                    .flatten()
                })
                .inner;
            if let Some(name) = picked {
                self.name = name;
                self.begin(Step::Connect);
            }
        }
    }

    fn discover(&mut self, server: ModelServer, details: bool) {
        let name = if details {
            Some(self.name.clone())
        } else {
            self.models.clear();
            None
        };
        let cancellation = Cancellation::default();
        let request = cancellation.clone();
        let (send, response) = mpsc::channel();
        if std::thread::Builder::new()
            .name("ndms-model-discovery".into())
            .spawn(move || {
                let result = match name {
                    Some(name) => server.describe(&name, &request).map(Found::Details),
                    None => server.discover(&request).map(Found::List),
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
            Ok(Found::List(models)) if models.is_empty() => Some(match self.protocol {
                ModelProtocol::OpenAi => {
                    "No models found. Load a model in your server, then list models again."
                }
                ModelProtocol::Ollama => {
                    "No models found. Install a model in Ollama, then list models again."
                }
            }),
            Ok(Found::List(models)) => {
                self.models = models;
                None
            }
            Ok(Found::Details(info)) => {
                let known = self
                    .models
                    .iter()
                    .find(|model| model.name == info.name)
                    .cloned()
                    .unwrap_or_default();
                let has_details = info.size_bytes.is_some()
                    || info.quantization.is_some()
                    || info.context_tokens.is_some()
                    || info.tools != ToolSupport::Unknown;
                self.keep_info(ModelInfo {
                    size_bytes: info.size_bytes.or(known.size_bytes),
                    quantization: info.quantization.or(known.quantization),
                    context_tokens: info.context_tokens.or(known.context_tokens),
                    tools: if info.tools == ToolSupport::Unknown {
                        known.tools
                    } else {
                        info.tools
                    },
                    name: info.name,
                });
                if self.enabled {
                    self.remember();
                }
                (!has_details).then_some("Additional model details are unavailable.")
            }
            Err(AssistantError::ModelUnauthorized) => {
                Some("The server did not accept the API key. Check the key and try again.")
            }
            Err(_) if details => Some("Additional model details are unavailable."),
            Err(_) => {
                Some("Could not list models. Check the server and protocol, or enter a model name.")
            }
        };
    }
}

fn describe(model: &ModelInfo) -> String {
    let size = model
        .size_bytes
        .map_or_else(|| "unknown".into(), model_size);
    let quantization = model.quantization.as_deref().unwrap_or("unknown");
    let context = model
        .context_tokens
        .map_or_else(|| "unknown".into(), |tokens| format!("{tokens} tokens"));
    let tools = match model.tools {
        ToolSupport::Unknown => "",
        ToolSupport::Yes => " · Tools",
        ToolSupport::No => " · No tools",
    };
    format!("Size {size} · Quantization {quantization} · Context {context}{tools}")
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

fn protocol_label(protocol: ModelProtocol) -> &'static str {
    match protocol {
        ModelProtocol::OpenAi => "OpenAI-compatible",
        ModelProtocol::Ollama => "Ollama",
    }
}

#[cfg(test)]
impl LocalPanel {
    pub(super) fn enable(&mut self) {
        self.begin(Step::Connect);
    }
}
