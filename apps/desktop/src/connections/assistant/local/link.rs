// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ModelConnection, Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! What the Assistant remembers about model servers: their addresses and models, the servers the
//! user allowed, and which of them have an API key. The keys themselves stay in the system's
//! password store. The skills the user turned off are kept here too.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
};

use ndms_assistant::{ApiKey, ModelAddress, ModelInfo, ModelProtocol, Network, Proxy, ToolSupport};
use serde::{Deserialize, Serialize};

use super::super::history::{checked_folders, redirected};
use crate::settings::connections::{Token, Vault, vault};

const VERSION: u32 = 1;
const MAX_BYTES: u64 = 64 * 1024;
const VIA: &str = " via ";

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    #[default]
    OpenAi,
    Ollama,
}

impl From<ModelProtocol> for Kind {
    fn from(protocol: ModelProtocol) -> Self {
        match protocol {
            ModelProtocol::OpenAi => Self::OpenAi,
            ModelProtocol::Ollama => Self::Ollama,
        }
    }
}

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Server {
    pub address: String,
    pub model: String,
    context_tokens: Option<u64>,
    tools: Option<bool>,
}

impl Server {
    pub fn info(&self) -> ModelInfo {
        ModelInfo {
            name: self.model.clone(),
            context_tokens: self.context_tokens,
            tools: match self.tools {
                None => ToolSupport::Unknown,
                Some(true) => ToolSupport::Yes,
                Some(false) => ToolSupport::No,
            },
            ..ModelInfo::default()
        }
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Saved {
    version: u32,
    protocol: Kind,
    open_ai: Server,
    ollama: Server,
    /// Reopen the connection at the next start. That alone contacts no server.
    connected: bool,
    /// Servers on other computers that the user allowed, as `scheme://host:port`. One reached
    /// through a proxy ends with ` via scheme://host:port`, so another way there needs a new yes.
    allowed: BTreeSet<String>,
    /// Servers with a key in the password store, as `host:port`.
    keys: BTreeSet<String>,
    /// Skills the user turned off. They go along with no request.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    skills_off: BTreeSet<String>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            version: VERSION,
            protocol: Kind::default(),
            open_ai: Server::default(),
            ollama: Server::default(),
            connected: false,
            allowed: BTreeSet::new(),
            keys: BTreeSet::new(),
            skills_off: BTreeSet::new(),
        }
    }
}

pub(super) struct Key {
    pub value: ApiKey,
    pub saved: bool,
}

enum KeyResult {
    Loaded(Option<ApiKey>),
    Saved(bool),
    Forgotten(bool),
}

struct KeyJob {
    server: String,
    result: Receiver<KeyResult>,
}

pub(super) type Vaults = Arc<dyn Fn(&str) -> Option<Arc<dyn Vault>> + Send + Sync>;

pub(super) struct Link {
    state: Option<PathBuf>,
    /// False after the file could not be read, so a newer or damaged file is not replaced.
    writable: bool,
    saved: Saved,
    keys: HashMap<String, Key>,
    unread: HashSet<String>,
    job: Option<KeyJob>,
    vaults: Vaults,
    network: Network,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            state: None,
            writable: true,
            saved: Saved::default(),
            keys: HashMap::new(),
            unread: HashSet::new(),
            job: None,
            vaults: Arc::new(|server| {
                if cfg!(test) {
                    return None;
                }
                vault::system(format!("assistant/{server}"), "NDMS (Assistant)")
            }),
            // A proxy on the developer's computer must not change a test.
            network: if cfg!(test) {
                Network::new(|_| None)
            } else {
                Network::default()
            },
        }
    }
}

impl Link {
    pub fn open(state: &Path) -> Self {
        let saved = read(state);
        Self {
            state: Some(state.to_owned()),
            writable: saved.is_ok(),
            saved: saved.unwrap_or_default(),
            ..Self::default()
        }
    }

    pub fn unreadable(&self) -> bool {
        !self.writable
    }

    #[cfg(test)]
    pub fn use_vaults(&mut self, vaults: Vaults) {
        self.vaults = vaults;
    }

    #[cfg(test)]
    pub fn use_network(&mut self, network: Network) {
        self.network = network;
    }

    pub fn network(&self) -> &Network {
        &self.network
    }

    pub fn proxy(&self, address: &ModelAddress) -> Option<Proxy> {
        address.proxy(&self.network)
    }

    /// What the user allows: the server and the way there.
    fn route(&self, address: &ModelAddress) -> String {
        match self.proxy(address) {
            Some(proxy) => format!("{}{VIA}{proxy}", address.origin()),
            None => address.origin(),
        }
    }

    pub fn protocol(&self) -> ModelProtocol {
        match self.saved.protocol {
            Kind::OpenAi => ModelProtocol::OpenAi,
            Kind::Ollama => ModelProtocol::Ollama,
        }
    }

    pub fn connected(&self) -> bool {
        self.saved.connected
    }

    pub fn server(&self, protocol: ModelProtocol) -> &Server {
        match protocol {
            ModelProtocol::OpenAi => &self.saved.open_ai,
            ModelProtocol::Ollama => &self.saved.ollama,
        }
    }

    /// Keep the address and the model of a connection that worked as typed.
    pub fn remember(
        &mut self,
        protocol: ModelProtocol,
        address: &ModelAddress,
        model: &ModelInfo,
        connected: bool,
    ) -> Option<&'static str> {
        let server = Server {
            address: address.to_string(),
            model: model.name.clone(),
            context_tokens: model.context_tokens,
            tools: match model.tools {
                ToolSupport::Unknown => None,
                ToolSupport::Yes => Some(true),
                ToolSupport::No => Some(false),
            },
        };
        self.change(|saved| {
            saved.protocol = protocol.into();
            saved.connected = connected;
            match protocol {
                ModelProtocol::OpenAi => saved.open_ai = server,
                ModelProtocol::Ollama => saved.ollama = server,
            }
        })
    }

    pub fn disconnect(&mut self) -> Option<&'static str> {
        self.change(|saved| saved.connected = false)
    }

    pub fn allowed(&self, address: &ModelAddress) -> bool {
        address.on_this_computer() || self.saved.allowed.contains(&self.route(address))
    }

    pub fn allow(&mut self, address: &ModelAddress, allowed: bool) -> Option<&'static str> {
        let (origin, route) = (address.origin(), self.route(address));
        self.change(|saved| {
            if allowed {
                saved.allowed.insert(route);
            } else {
                let server = |route: &String| {
                    let rest = route.strip_prefix(&origin);
                    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(VIA))
                };
                saved.allowed.retain(|route| !server(route));
            }
        })
    }

    pub fn skill_off(&self, id: &str) -> bool {
        self.saved.skills_off.contains(id)
    }

    pub fn set_skill_off(&mut self, id: &str, off: bool) -> Option<&'static str> {
        self.change(|saved| {
            if off {
                saved.skills_off.insert(id.to_owned());
            } else {
                saved.skills_off.remove(id);
            }
        })
    }

    pub fn key(&self, address: &ModelAddress) -> Option<&Key> {
        self.keys.get(&address.authority())
    }

    /// Whether the password store holds a key that has not been read yet.
    pub fn locked(&self, address: &ModelAddress) -> bool {
        let server = address.authority();
        self.saved.keys.contains(&server)
            && !self.keys.contains_key(&server)
            && !self.unread.contains(&server)
    }

    pub fn working(&self) -> bool {
        self.job.is_some()
    }

    pub fn unlock(&mut self, address: &ModelAddress) {
        self.unread.remove(&address.authority());
        self.start(address.authority(), KeyResult::Loaded(None), |vault| {
            KeyResult::Loaded(
                vault
                    .and_then(|vault| vault.load().ok()?)
                    .and_then(|token| ApiKey::parse(token.text()).ok()),
            )
        });
    }

    /// The key works at once and stays for this session even if it cannot be saved.
    pub fn save_key(&mut self, address: &ModelAddress, value: ApiKey) {
        let server = address.authority();
        self.unread.remove(&server);
        let key = value.clone();
        self.keys.insert(
            server.clone(),
            Key {
                value,
                saved: false,
            },
        );
        self.start(server, KeyResult::Saved(false), move |vault| {
            KeyResult::Saved(vault.is_some_and(|vault| {
                Token::parse(key.expose().to_owned()).is_ok_and(|token| vault.save(&token))
            }))
        });
    }

    pub fn forget_key(&mut self, address: &ModelAddress) {
        let server = address.authority();
        self.keys.remove(&server);
        if self.saved.keys.contains(&server) {
            // Do not read it again in this session, even if the store refuses to remove it.
            self.unread.insert(server.clone());
            self.start(server, KeyResult::Forgotten(false), |vault| {
                KeyResult::Forgotten(vault.is_some_and(|vault| vault.forget()))
            });
        }
    }

    fn start(
        &mut self,
        server: String,
        failed: KeyResult,
        work: impl FnOnce(Option<Arc<dyn Vault>>) -> KeyResult + Send + 'static,
    ) {
        let (send, result) = mpsc::channel();
        let vaults = self.vaults.clone();
        let name = server.clone();
        let started = std::thread::Builder::new()
            .name("ndms-assistant-key".into())
            .spawn({
                let send = send.clone();
                move || {
                    let _ = send.send(work(vaults(&name)));
                }
            });
        if started.is_err() {
            let _ = send.send(failed);
        }
        self.job = Some(KeyJob { server, result });
    }

    /// Take a finished password store request. The message says what the user should know.
    pub fn poll(&mut self) -> Option<&'static str> {
        let result = match self.job.as_ref()?.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        let server = self.job.take()?.server;
        match result {
            Some(KeyResult::Loaded(Some(value))) => {
                self.keys.insert(server, Key { value, saved: true });
                None
            }
            Some(KeyResult::Saved(true)) => {
                if let Some(key) = self.keys.get_mut(&server) {
                    key.saved = true;
                }
                self.change(|saved| {
                    saved.keys.insert(server);
                })
            }
            Some(KeyResult::Forgotten(true)) => self.change(|saved| {
                saved.keys.remove(&server);
            }),
            Some(KeyResult::Saved(false)) => Some(
                "The system's password store did not take the API key. It is kept until NDMS closes.",
            ),
            Some(KeyResult::Forgotten(false)) => {
                Some("The system's password store did not remove the API key. Remove it there.")
            }
            Some(KeyResult::Loaded(None)) | None => {
                self.unread.insert(server);
                Some("The saved API key could not be read. Enter it again.")
            }
        }
    }

    fn change(&mut self, edit: impl FnOnce(&mut Saved)) -> Option<&'static str> {
        let before = self.saved.clone();
        edit(&mut self.saved);
        if self.saved == before || !self.writable {
            return None;
        }
        let state = self.state.as_ref()?;
        write(state, &self.saved)
            .is_err()
            .then_some("The model connection could not be saved. It lasts until NDMS closes.")
    }
}

const FILE: &str = "connection.json";

fn read(state: &Path) -> io::Result<Saved> {
    let folder = match checked_folders(state, &[Path::new("assistant")], false) {
        Ok(folder) => folder,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    };
    let path = folder.join(FILE);
    match path.symlink_metadata() {
        Ok(metadata)
            if metadata.is_file() && !redirected(&metadata) && metadata.len() <= MAX_BYTES => {}
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX_BYTES).read_to_end(&mut bytes)?;
    let saved: Saved = serde_json::from_slice(&bytes)?;
    if saved.version != VERSION {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(saved)
}

fn write(state: &Path, saved: &Saved) -> io::Result<()> {
    let folder = checked_folders(state, &[Path::new("assistant")], true)?;
    let mut staged = tempfile::NamedTempFile::new_in(&folder)?;
    staged.write_all(&serde_json::to_vec_pretty(saved)?)?;
    staged.flush()?;
    staged.as_file().sync_all()?;
    staged.persist(folder.join(FILE))?;
    Ok(())
}
