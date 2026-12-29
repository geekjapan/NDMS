// SPDX-License-Identifier: AGPL-3.0-only
// Catalog format adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{ENGLISH, MAX_FILE_BYTES, Pack, Packs, Translation, valid_code};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{
        LazyLock,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};

const BASE: &str = "https://raw.githubusercontent.com/nota-daw/nota-translations";
const INDEX: &str = "published/index.json";
const MAX_INDEX_BYTES: u64 = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(12);
const UNREACHABLE: &str = "Could not reach the public translation catalog.";
const INVALID_INDEX: &str = "The public translation catalog is invalid.";
const INVALID_DOWNLOAD: &str = "The downloaded translation failed verification.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RepositoryVersion {
    version: u32,
    commit: String,
    sha256: String,
}

#[derive(Clone, Deserialize)]
struct Offer {
    code: String,
    name: String,
    path: String,
    size: u64,
    #[serde(flatten)]
    source: RepositoryVersion,
    #[serde(skip)]
    coverage: Option<u8>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    format_version: u32,
    #[serde(default)]
    references: serde_json::Value,
    languages: Vec<serde_json::Value>,
}

static KEY_SET: LazyLock<String> = LazyLock::new(|| {
    let mut lines = ENGLISH
        .iter()
        .map(|reference| {
            let kind = if reference.counted { "plural" } else { "text" };
            let indices = (0..=9)
                .filter(|i| reference.indices & (1 << i) != 0)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",");
            format!("{}\t{kind}\t{indices}", reference.key)
        })
        .collect::<Vec<_>>();
    lines.sort_unstable();
    ndms_catalog::sha256(lines.join("\n").as_bytes())[..16].to_owned()
});

fn coverage_keys(references: &serde_json::Value) -> Vec<&str> {
    const NOTA_VERSION: &[u32] = &[0, 64, 1];
    let mut versions = references
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(version, hash)| {
            let core = version.split(['-', '+']).next()?;
            let parts = core
                .split('.')
                .map(str::parse::<u32>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            let hash = hash.as_str()?;
            ((2..=4).contains(&parts.len()) && parts.as_slice() <= NOTA_VERSION && !hash.is_empty())
                .then_some((parts, hash))
        })
        .collect::<Vec<_>>();
    versions.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    std::iter::once(KEY_SET.as_str())
        .chain(versions.into_iter().map(|(_, hash)| hash))
        .collect()
}

fn lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl Offer {
    fn title(&self) -> String {
        let name = format!("{} ({})", self.name, self.code);
        match self.coverage {
            Some(coverage) => format!("{name} · {coverage}%"),
            None => name,
        }
    }

    fn valid(&self) -> bool {
        self.code.len() <= 12
            && !matches!(self.code.as_str(), "en" | "ja")
            && valid_code(&self.code)
            && !self.name.trim().is_empty()
            && self.name.encode_utf16().count() <= 40
            && !self.name.contains(char::is_control)
            && matches!(self.source.commit.len(), 40 | 64)
            && lower_hex(&self.source.commit)
            && self.source.sha256.len() == 64
            && lower_hex(&self.source.sha256)
            && self.source.version > 0
            && (1..=MAX_FILE_BYTES).contains(&self.size)
            && self.path.len() <= 256
            && !self.path.contains("..")
            && self.path.ends_with(".json")
            && self.path.split('/').all(|part| {
                !part.is_empty()
                    && part != "."
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
            })
    }

    fn action(&self, packs: &Packs) -> Action {
        match packs.installed.get(&self.code) {
            None => Action::Install,
            Some(pack) => match &pack.0.repository {
                Some(source) if self.source.version > source.version => Action::Update,
                Some(_) => Action::Installed,
                None => Action::Local,
            },
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Install,
    Update,
    Installed,
    Local,
}

fn parse_index(data: &[u8]) -> Result<Vec<Offer>, &'static str> {
    if data.len() as u64 > MAX_INDEX_BYTES {
        return Err(INVALID_INDEX);
    }
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let index: Index = serde_json::from_slice(data).map_err(|_| INVALID_INDEX)?;
    if index.format_version != 1 {
        return Err("This translation catalog format is unsupported.");
    }

    let keys = coverage_keys(&index.references);
    let mut offers = BTreeMap::new();
    for value in index.languages {
        let coverage = value.get("coverage").and_then(|coverage| {
            keys.iter().find_map(|&key| {
                coverage
                    .get(key)?
                    .as_u64()
                    .filter(|&c| c <= 100)
                    .map(|c| c as u8)
            })
        });
        let Ok(mut offer) = serde_json::from_value::<Offer>(value) else {
            continue;
        };
        offer.coverage = coverage;
        if offer.valid() && offers.insert(offer.code.clone(), offer).is_some() {
            return Err(INVALID_INDEX);
        }
    }
    Ok(offers.into_values().collect())
}

enum Request {
    Refresh,
    Download(Offer),
}

enum Reply {
    Index(Vec<Offer>),
    Download(Offer, Pack),
}

impl Request {
    fn read(
        self,
        get: impl FnOnce(&str, u64) -> Result<Vec<u8>, &'static str>,
    ) -> Result<Reply, &'static str> {
        match self {
            Self::Refresh => parse_index(&get(INDEX, MAX_INDEX_BYTES)?).map(Reply::Index),
            Self::Download(offer) => {
                if !offer.valid() {
                    return Err(INVALID_DOWNLOAD);
                }
                let path = format!("{}/{}", offer.source.commit, offer.path);
                let bytes = get(&path, offer.size)?;
                if bytes.len() as u64 != offer.size
                    || ndms_catalog::sha256(&bytes) != offer.source.sha256
                {
                    return Err(INVALID_DOWNLOAD);
                }
                let pack = Pack::parse(&bytes).map_err(|_| INVALID_DOWNLOAD)?;
                if pack.0.code != offer.code {
                    return Err(INVALID_DOWNLOAD);
                }
                Ok(Reply::Download(offer, pack))
            }
        }
    }
}

fn fetch(path: &str, limit: u64) -> Result<Vec<u8>, &'static str> {
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut response = agent
        .get(format!("{BASE}/{path}"))
        .header("User-Agent", "NDMS-translation-catalog")
        .call()
        .map_err(|_| UNREACHABLE)?;
    if response.status() != 200 {
        return Err(UNREACHABLE);
    }
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|_| "Could not read the translation response within its size and time limits.")
}

type Fetch = dyn Fn(&str, u64) -> Result<Vec<u8>, &'static str> + Send + Sync;
type Outcome = Result<Reply, &'static str>;

struct Active {
    result: Receiver<Outcome>,
    downloading: bool,
    discarded: bool,
}

#[derive(Default)]
pub(in crate::settings) struct Catalog {
    offers: Option<Vec<Offer>>,
    active: Option<Active>,
    error: Option<&'static str>,
    #[cfg(test)]
    test_fetch: Option<std::sync::Arc<Fetch>>,
}

impl Catalog {
    pub(super) fn installed_title(&self, pack: &Pack) -> String {
        let data = &pack.0;
        let name = format!("{} ({})", data.name, data.code);
        let published = data.repository.as_ref().and_then(|source| {
            self.offers
                .as_ref()?
                .iter()
                .find(|offer| offer.code == data.code && offer.source.sha256 == source.sha256)?
                .coverage
        });
        match published {
            Some(percent) => format!("{name} · {percent}%"),
            None => format!("{name} · {}% NDMS", pack.coverage()),
        }
    }

    pub(super) fn picker(&mut self, ui: &mut egui::Ui, packs: &Packs, translation: &Translation) {
        let Some(offers) = &self.offers else { return };
        for offer in offers
            .iter()
            .filter(|o| matches!(o.action(packs), Action::Install))
        {
            let title = format!("{} · {}", offer.title(), translation.text("Install"));
            if ui
                .add_enabled(
                    self.active.is_none(),
                    egui::Button::selectable(false, title),
                )
                .clicked()
            {
                ui.close();
                self.request(ui.ctx(), Request::Download(offer.clone()));
                break;
            }
        }
    }

    pub(in crate::settings) fn discard(&mut self) {
        self.error = None;
        if let Some(active) = &mut self.active {
            // Keep the slot until the bounded read ends, even across closing and reopening.
            active.discarded = true;
        }
    }

    pub(in crate::settings) fn editing_locked(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.downloading && !active.discarded)
    }

    fn request(&mut self, ctx: &egui::Context, request: Request) {
        if self.active.is_some() {
            return;
        }
        self.error = None;
        let downloading = matches!(request, Request::Download(_));
        let (tx, result) = mpsc::channel();
        let ctx = ctx.clone();
        #[cfg(test)]
        let test_fetch = self.test_fetch.clone();
        match std::thread::Builder::new()
            .name("translation-catalog".into())
            .spawn(move || {
                let get: &Fetch = &fetch;
                #[cfg(test)]
                let get = test_fetch.as_deref().unwrap_or(get);
                let _ = tx.send(request.read(get));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.active = Some(Active {
                    result,
                    downloading,
                    discarded: false,
                });
            }
            Err(_) => self.error = Some("Could not start the translation request."),
        }
    }

    pub(in crate::settings) fn poll(&mut self, ctx: &egui::Context, packs: &mut Packs) {
        let Some(active) = &self.active else {
            return;
        };
        let result = match active.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(UNREACHABLE),
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(250));
                return;
            }
        };
        let discarded = active.discarded;
        self.active = None;
        if discarded {
            return;
        }
        match result {
            Ok(Reply::Index(offers)) => self.offers = Some(offers),
            Ok(Reply::Download(offer, mut pack)) => {
                let action = offer.action(packs);
                if matches!(action, Action::Install | Action::Update) {
                    if matches!(action, Action::Install) {
                        packs.selected = Some(offer.code.clone());
                    }
                    std::sync::Arc::make_mut(&mut pack.0).repository = Some(offer.source);
                    packs.installed.insert(offer.code, pack);
                }
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, packs: &Packs, translation: &Translation) {
        let tr = |text: &'static str| translation.text(text);
        let idle = self.active.is_none();
        let refresh = if self.offers.is_some() {
            "Refresh languages"
        } else {
            "Show available languages"
        };
        if ui
            .add_enabled(idle, egui::Button::new(tr(refresh)))
            .clicked()
        {
            self.request(ui.ctx(), Request::Refresh);
        }
        if let Some(status) = self
            .active
            .as_ref()
            .map(|active| {
                if active.discarded {
                    "Finishing previous translation request…"
                } else if active.downloading {
                    "Downloading translation…"
                } else {
                    "Fetching available languages…"
                }
            })
            .or(self.error)
        {
            let response = ui.label(tr(status));
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_live(egui::accesskit::Live::Polite);
            });
        }

        let Some(offers) = &self.offers else {
            return;
        };
        if offers.is_empty() {
            ui.small(tr("No downloadable languages were found."));
            return;
        }
        let mut requested = None;
        for offer in offers {
            ui.horizontal_wrapped(|ui| {
                let title = format!("{} ({})", offer.name, offer.code);
                ui.label(offer.title());
                let action = offer.action(packs);
                let control = match action {
                    Action::Install => tr("Install"),
                    Action::Update => tr("Update translation"),
                    Action::Installed => tr("Installed"),
                    Action::Local => tr("Local translation file"),
                };
                if matches!(action, Action::Install | Action::Update) {
                    let button = ui.add_enabled(idle, egui::Button::new(control));
                    ui.ctx().accesskit_node_builder(button.id, |node| {
                        node.set_label(format!("{control} · {title}"));
                    });
                    if button.clicked() {
                        requested = Some(offer.clone());
                    }
                } else {
                    ui.small(control);
                }
            });
        }
        if let Some(offer) = requested {
            self.request(ui.ctx(), Request::Download(offer));
        }
    }
}

#[cfg(test)]
mod tests;
