// SPDX-License-Identifier: AGPL-3.0-only
// Catalog format adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{ENGLISH, MAX_FILE_BYTES, Pack, Packs, Translation, valid_code};
use crate::settings::Preferences;
use eframe::egui;
use ndms_network::Network;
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
const CACHE: &str = "translation-index";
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
    Index(Vec<Offer>, String),
    Download(Offer, Pack),
}

impl Request {
    fn read(
        self,
        get: impl FnOnce(&str, u64) -> Result<Vec<u8>, &'static str>,
    ) -> Result<Reply, &'static str> {
        match self {
            Self::Refresh => {
                let bytes = get(INDEX, MAX_INDEX_BYTES)?;
                let offers = parse_index(&bytes)?;
                Ok(Reply::Index(
                    offers,
                    String::from_utf8(bytes).map_err(|_| INVALID_INDEX)?,
                ))
            }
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
    fetch_through(&Network::default(), path, limit)
}

fn fetch_through(network: &Network, path: &str, limit: u64) -> Result<Vec<u8>, &'static str> {
    let url = format!("{BASE}/{path}");
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false);
    let mut response = network
        .agent(&url, config)
        .get(&url)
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    Draft,
    Saved,
}

enum Job {
    Browse,
    Locate(String, Destination),
    Download(String, Destination),
    Discarded,
}

impl Job {
    fn saved(&self) -> Option<&str> {
        match self {
            Self::Locate(code, Destination::Saved) | Self::Download(code, Destination::Saved) => {
                Some(code)
            }
            _ => None,
        }
    }
}

struct Active {
    result: Receiver<Outcome>,
    job: Job,
}

enum Failure {
    List(&'static str),
    Download(String, &'static str),
}

impl Failure {
    fn message(&self, tr: &Translation) -> String {
        match self {
            Self::List(reason) => tr.format("{0}", &[tr.text(reason)]),
            Self::Download(name, reason) => {
                tr.format("Could not download {0}. {1}", &[name, tr.text(reason)])
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct CachedIndex {
    checked: i64,
    json: String,
}

impl crate::settings::Settings {
    pub(crate) fn load_language_index(&mut self, storage: Option<&dyn eframe::Storage>) {
        let Some(cache) = storage.and_then(|s| eframe::get_value::<CachedIndex>(s, CACHE)) else {
            return;
        };
        let Ok(offers) = parse_index(cache.json.as_bytes()) else {
            return;
        };
        let age = chrono::Utc::now().timestamp().saturating_sub(cache.checked);
        self.translation_catalog.list_checked = (0..86400).contains(&age);
        self.translation_catalog.offers = Some(offers);
    }

    pub(crate) fn save_language_index(&mut self, storage: &mut dyn eframe::Storage) -> bool {
        let Some(cache) = self.translation_catalog.pending_cache.take() else {
            return false;
        };
        eframe::set_value(storage, CACHE, &cache);
        true
    }
}

#[derive(Default)]
pub(in crate::settings) struct Catalog {
    offers: Option<Vec<Offer>>,
    pending_cache: Option<CachedIndex>,
    startup_checked: bool,
    list_checked: bool,
    pub(super) preferences_changed: bool,
    pub(super) dismissed: bool,
    active: Option<Active>,
    error: Option<Failure>,
    #[cfg(test)]
    test_fetch: Option<std::sync::Arc<Fetch>>,
}

impl Catalog {
    pub(in crate::settings) fn language_changed(&mut self, _saved: &Preferences) {
        #[cfg(all(target_os = "macos", not(test)))]
        super::macos::set(_saved.saved_translation().code());
        self.dismissed = false;
        self.preferences_changed = true;
    }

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
                self.download(ui.ctx(), offer.clone(), Destination::Draft);
                break;
            }
        }
    }

    pub(in crate::settings) fn discard(&mut self) {
        if self.editing_locked()
            && let Some(active) = &mut self.active
        {
            active.job = Job::Discarded;
        }
    }

    pub(in crate::settings) fn editing_locked(&self) -> bool {
        matches!(
            self.active.as_ref().map(|a| &a.job),
            Some(Job::Locate(_, Destination::Draft) | Job::Download(_, Destination::Draft))
        )
    }

    fn download(&mut self, ctx: &egui::Context, offer: Offer, destination: Destination) {
        let job = Job::Download(offer.code.clone(), destination);
        self.request(ctx, Request::Download(offer), job);
    }

    fn request(&mut self, ctx: &egui::Context, request: Request, job: Job) {
        if self.active.is_some() {
            return;
        }
        self.error = None;
        if matches!(request, Request::Refresh) {
            self.list_checked = true;
        }
        let (tx, result) = mpsc::channel();
        let ctx = ctx.clone();
        #[cfg(test)]
        let test_fetch = self.test_fetch.clone();
        match std::thread::Builder::new()
            .name("translation-catalog".into())
            .spawn(move || {
                #[cfg(not(test))]
                let get: &Fetch = &fetch;
                #[cfg(test)]
                let get: &Fetch = test_fetch.as_deref().unwrap_or(&|_, _| Err(UNREACHABLE));
                let _ = tx.send(request.read(get));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.active = Some(Active { result, job });
            }
            Err(_) => self.error = Some(Failure::List("Could not start the translation request.")),
        }
    }

    pub(in crate::settings) fn check_list(&mut self, ctx: &egui::Context) {
        if !self.list_checked {
            self.request(ctx, Request::Refresh, Job::Browse);
        }
    }

    fn startup(&mut self, ctx: &egui::Context, current: &Preferences) {
        if !current.automatic_update_checks || current.startup_language_override.is_some() {
            return;
        }
        let packs = &current.translations;
        let Some(code) = &packs.selected else { return };
        if let Some(installed) = packs.installed.get(code) {
            if installed.0.repository.is_some() {
                self.check_list(ctx);
            }
        } else if code.len() <= 12 && valid_code(code) && !matches!(code.as_str(), "en" | "ja") {
            if self.list_checked
                && let Some(offer) = self.offer(code).cloned()
            {
                self.download(ctx, offer, Destination::Saved);
                return;
            }
            self.request(
                ctx,
                Request::Refresh,
                Job::Locate(code.clone(), Destination::Saved),
            );
        }
    }

    pub(in crate::settings) fn poll(
        &mut self,
        ctx: &egui::Context,
        current: &mut Preferences,
        draft: Option<&mut Preferences>,
    ) {
        if !self.startup_checked {
            self.startup_checked = true;
            self.startup(ctx, current);
        }
        let Some(active) = &mut self.active else {
            return;
        };
        if let Some(code) = active.job.saved() {
            let wanted = |p: &Preferences| {
                p.automatic_update_checks && p.translations.missing_code() == Some(code)
            };
            if !wanted(current) || draft.as_deref().is_some_and(|p| !wanted(p)) {
                active.job = Job::Discarded;
            }
        }
        let result = match active.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(UNREACHABLE),
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(250));
                return;
            }
        };
        let job = self.active.take().unwrap().job;
        if matches!(job, Job::Discarded) {
            return;
        }
        match result {
            Ok(Reply::Index(offers, json)) => {
                self.pending_cache = Some(CachedIndex {
                    checked: chrono::Utc::now().timestamp(),
                    json,
                });
                self.offers = Some(offers);
                if let Job::Locate(code, destination) = job {
                    match self.offer(&code).cloned() {
                        Some(offer) => self.download(ctx, offer, destination),
                        None => {
                            self.error = Some(Failure::List(
                                "The selected language is not in the catalog.",
                            ))
                        }
                    }
                }
            }
            Ok(Reply::Download(offer, mut pack)) => {
                let Job::Download(_, destination) = job else {
                    return;
                };
                std::sync::Arc::make_mut(&mut pack.0).repository = Some(offer.source.clone());
                if destination == Destination::Saved {
                    let running = current.translation();
                    current.startup_language_override = Some(running.clone());
                    current
                        .translations
                        .installed
                        .insert(offer.code.clone(), pack.clone());
                    if let Some(draft) = draft {
                        draft.startup_language_override = Some(running);
                        draft.translations.installed.insert(offer.code, pack);
                    }
                    self.language_changed(current);
                } else if let Some(draft) = draft {
                    let packs = &mut draft.translations;
                    match offer.action(packs) {
                        Action::Install => packs.selected = Some(offer.code.clone()),
                        Action::Update => (),
                        _ => return,
                    }
                    packs.installed.insert(offer.code, pack);
                }
            }
            Err(error) => {
                self.error = Some(match job {
                    Job::Download(code, _) => Failure::Download(self.name(&code).to_owned(), error),
                    _ => Failure::List(error),
                })
            }
        }
    }

    fn offer(&self, code: &str) -> Option<&Offer> {
        self.offers
            .as_ref()?
            .iter()
            .find(|offer| offer.code == code)
    }

    fn name<'a>(&'a self, code: &'a str) -> &'a str {
        self.offer(code).map_or(code, |o| o.name.as_str())
    }

    fn status(&self, translation: &Translation) -> Option<String> {
        Some(match &self.active.as_ref()?.job {
            Job::Discarded => translation
                .text("Finishing previous translation request…")
                .to_owned(),
            Job::Download(code, _) => translation.format("Downloading {0}…", &[self.name(code)]),
            Job::Locate(..) | Job::Browse => {
                translation.text("Fetching available languages…").to_owned()
            }
        })
    }

    pub(super) fn background_status(&self, tr: &Translation) -> Option<String> {
        self.active.as_ref()?.job.saved()?;
        self.status(tr)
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
            self.request(ui.ctx(), Request::Refresh, Job::Browse);
        }
        if let Some(code) = packs.missing_code()
            && code.len() <= 12
            && ui
                .add_enabled(
                    idle,
                    egui::Button::new(translation.format("Download {0}", &[self.name(code)])),
                )
                .clicked()
        {
            self.request(
                ui.ctx(),
                Request::Refresh,
                Job::Locate(code.to_owned(), Destination::Draft),
            );
        }
        if let Some(status) = self.status(translation).or_else(|| {
            self.error
                .as_ref()
                .map(|failure| failure.message(translation))
        }) {
            let response = ui.label(status);
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_live(egui::accesskit::Live::Polite);
            });
        }

        if let Some(active) = &mut self.active
            && !matches!(active.job, Job::Discarded)
        {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.small_button(tr("Cancel download")).clicked() {
                    active.job = Job::Discarded;
                }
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
            self.download(ui.ctx(), offer, Destination::Draft);
        }
    }
}

#[cfg(test)]
mod tests;
