// SPDX-License-Identifier: AGPL-3.0-only
// Protocol compatibility with Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{HeaderMap, Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use ndms_session::{Command, ProjectSession, SampleInstrumentKind, Stamp, TrackId};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::time::timeout;

use crate::host_request::Progress;
use crate::local_catalog::LocalCatalogs;
use crate::protocol::{self, Call, Target};
use crate::tools;
use crate::user_tool::{Publications, SharedPublications};
use crate::{
    ApprovedDeviceSource, ApprovedModelInventory, ApprovedSampleCatalog, AudioInputView,
    DownloadCatalog, EngineDiagnosticsView, HostAction, HostRequest, HostRequestError, MeterView,
    ProjectOwnerCommand, SessionAction, SessionActionKind, SessionRuntimeView, Toolsets,
    TransportCommand, TransportView, UserTool, UserToolInvocation,
};

mod script_requests;

const DEADLINE: Duration = Duration::from_secs(3);
const CONNECTION_DEADLINE: Duration = Duration::from_secs(120);
const STANDARD_FINISH_DEADLINE: Duration = Duration::from_secs(7);
const APPROVAL_DEADLINE: Duration = Duration::from_secs(90);
const ANALYSIS_RUN_LIMIT: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Default)]
pub(crate) struct AnalysisStart(Arc<OnceLock<tokio::time::Instant>>);

impl AnalysisStart {
    pub(crate) fn approve(&self) -> bool {
        self.0.set(tokio::time::Instant::now()).is_ok()
    }

    async fn deadline(&self, initial: Duration, grace: Duration) {
        let limit = tokio::time::Instant::now() + initial;
        tokio::time::sleep_until(limit).await;
        if let Some(start) = self.0.get().filter(|start| **start <= limit) {
            tokio::time::sleep_until(*start + ANALYSIS_RUN_LIMIT + grace).await;
        }
    }
}

const MAX_BODY: usize = 256 * 1024;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
/// A plug-in state that the owner lets clients restore may fill one request of the original.
const MAX_STATE_BODY: usize = crate::plugin_tools::MAX_STATE_TEXT + 4096;
const QUEUE_CAPACITY: usize = 8;

type Reply = Response<Full<Bytes>>;

pub struct McpServer {
    addr: SocketAddr,
    toolsets: Toolsets,
    transport_allowed: Arc<AtomicBool>,
    publications: SharedPublications,
    catalogs: Arc<Mutex<LocalCatalogs>>,
    queue: mpsc::Receiver<Pending>,
    consolidation_sample_rate: Option<(u64, NonZeroU32)>,
    stamp: Arc<Mutex<Option<Stamp>>>,
    stop: Option<oneshot::Sender<bool>>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Clone, Copy)]
enum Recording<'a> {
    Idle,
    Session {
        /// Whether the take continues through a clock edit.
        follows: &'a dyn Fn(&ProjectSession, &Command) -> bool,
    },
    /// Strata owns the running processor. `open` until its loop stops recording.
    Loop {
        open: bool,
    },
    Automation,
}

struct Pending {
    analysis: AnalysisStart,
    call: Call,
    host_version: u64,
    observed: Option<Stamp>,
    claimed: Arc<AtomicBool>,
    progress: Arc<Progress>,
    reply: oneshot::Sender<Value>,
}

#[derive(Clone)]
struct HttpState {
    analysis: AnalysisStart,
    addr: SocketAddr,
    publications: SharedPublications,
    catalogs: Arc<Mutex<LocalCatalogs>>,
    queue: mpsc::Sender<Pending>,
    stamp: Arc<Mutex<Option<Stamp>>>,
    toolsets: Toolsets,
    transport_allowed: Arc<AtomicBool>,
    approvals: Arc<Semaphore>,
}

impl McpServer {
    /// Maximum number of owner-selected audio snapshots available for loading or preview.
    pub const MAX_SAMPLE_REFERENCES: usize = 128;

    /// Starts an IPv4 loopback-only listener. Port zero requests an ephemeral port.
    pub fn start(port: u16) -> io::Result<Self> {
        Self::start_with_toolsets(port, Toolsets::default())
    }

    pub fn start_with_toolsets(port: u16, toolsets: Toolsets) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let async_listener = {
            let _enter = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        let (send, queue) = mpsc::channel(QUEUE_CAPACITY);
        let (stop, stopped) = oneshot::channel();
        let stamp = Arc::new(Mutex::new(None));
        let publications = Arc::new(Mutex::new(Publications::default()));
        let transport_allowed = Arc::new(AtomicBool::new(false));
        let catalogs = Arc::new(Mutex::new(LocalCatalogs::default()));
        let state = HttpState {
            analysis: AnalysisStart::default(),
            addr,
            publications: publications.clone(),
            catalogs: catalogs.clone(),
            transport_allowed: transport_allowed.clone(),
            queue: send,
            approvals: Arc::new(Semaphore::new(2)),
            stamp: stamp.clone(),
            toolsets,
        };
        let worker = thread::Builder::new()
            .name("ndms-mcp".into())
            .spawn(move || runtime.block_on(serve(async_listener, state, stopped)))?;
        Ok(Self {
            addr,
            toolsets,
            publications,
            catalogs,
            transport_allowed,
            queue,
            consolidation_sample_rate: None,
            stamp,
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn has_toolset(&self, name: &str) -> bool {
        self.toolsets.includes(name)
    }

    /// Publish descriptors only after the project owner explicitly approved external use.
    /// The owner supplies the approved implementation separately when polling.
    pub fn publish_user_tools(&mut self, tools: Vec<UserTool>) -> io::Result<()> {
        self.update_user_tools(tools, &[])
    }

    /// Replace the approved tool list, preserving pending calls for explicitly retained tools.
    /// Each retained name must occur once, with identical metadata in both lists. The owner must
    /// retain only tools whose approved implementations are unchanged.
    pub fn update_user_tools(
        &mut self,
        tools: Vec<UserTool>,
        retained: &[String],
    ) -> io::Result<()> {
        if !tools.is_empty() && !self.toolsets.includes("scripting") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The scripting toolset is disabled",
            ));
        }
        self.publications
            .lock()
            .expect("MCP publications lock")
            .replace(tools, retained)
    }

    /// Publish only the owner's approved snapshot. No client path is resolved on disk.
    pub fn set_user_presets(&mut self, entries: Option<&[crate::UserPreset]>) {
        let entries = entries.filter(|_| self.toolsets.includes("library"));
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        let host = &mut catalogs.host;
        if let Some(current) = &host.user_presets {
            if entries.is_some_and(|entries| current.matches(entries)) {
                return;
            }
            host.catalog_changed();
        }
        host.user_presets = entries.map(|v| Arc::new(crate::presets::UserPresets::new(v)));
        if host.user_presets.is_none() {
            host.set_script_user_preset_edits(None);
        }
    }

    /// Permit MCP clients to propose drafts for local owner review.
    pub fn set_script_drafts_enabled(&mut self, enabled: bool) {
        let enabled = enabled && self.toolsets.includes("scripting");
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| std::mem::replace(&mut host.script_drafts, enabled) != enabled);
    }

    /// Share the exact reviewed source selected by the owner for this project revision.
    pub fn publish_script_source(
        &mut self,
        source: Option<crate::ApprovedUserToolSource>,
    ) -> io::Result<()> {
        if source
            .as_ref()
            .is_some_and(|source| !self.toolsets.includes("scripting") || !source.valid())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid user tool source publication",
            ));
        }
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .script_source = source.map(Arc::new);
        Ok(())
    }

    /// Let clients read back the proposals that they sent and the owner has not decided on.
    pub fn publish_script_drafts(&mut self, drafts: Vec<crate::PendingUserTool>) -> io::Result<()> {
        if !drafts.is_empty()
            && (!self.toolsets.includes("scripting")
                || !drafts.iter().all(crate::PendingUserTool::valid))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid user tool draft publication",
            ));
        }
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .script_drafts = drafts.into();
        Ok(())
    }

    /// Permit owner review for writes to the desktop Browser preset store.
    pub fn set_preset_save_enabled(&mut self, enabled: bool) {
        let enabled = enabled && self.toolsets.includes("library");
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| std::mem::replace(&mut host.preset_save, enabled) != enabled);
    }

    pub fn set_mosaic_preset_publication(
        &mut self,
        snapshot: Option<(u64, &[crate::MosaicPresetRow])>,
        allow_scan: bool,
    ) -> std::io::Result<()> {
        let snapshot = snapshot.filter(|_| self.has_toolset("instruments"));
        if snapshot.is_some_and(|(_, rows)| !crate::mosaic_packs::valid_rows(rows)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Invalid Mosaic preset publication",
            ));
        }
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| {
                if let Some((revision, rows)) = snapshot {
                    if host.mosaic_presets.as_ref().is_some_and(|old| {
                        old.revision == revision && old.rows == rows && old.allow_scan == allow_scan
                    }) {
                        return false;
                    }
                    host.mosaic_presets = Some(crate::mosaic_packs::Publication {
                        revision,
                        rows: rows.to_vec(),
                        allow_scan,
                    });
                    true
                } else {
                    host.mosaic_presets.take().is_some()
                }
            });
        Ok(())
    }

    /// Capture a revocable handle to the catalog already shared by the owner.
    pub fn script_sample_publication(&self) -> Option<crate::SamplePublication> {
        self.has_toolset("library")
            .then(|| crate::SamplePublication::capture(&self.catalogs))
            .flatten()
    }

    /// Publish an owner-approved metadata snapshot. This never scans or opens a sample path.
    pub fn set_sample_catalog(&mut self, catalog: Option<ApprovedSampleCatalog>) -> io::Result<()> {
        if catalog.is_some() && !self.toolsets.includes("library") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The library toolset is disabled",
            ));
        }
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        catalogs.samples = catalog.map(Arc::new);
        catalogs.host.update(|host| {
            // The owner may have shared a desktop instrument independently of this catalog.
            Arc::make_mut(&mut host.sample_receipts).retain(|_, grants| {
                grants.retain(|grant| grant.catalog_reference.is_none());
                !grants.is_empty()
            });
            let revoked_preview = host.file_preview.take().is_some();
            let revoked_folders = host.sample_folders.take().is_some();
            !std::mem::take(&mut host.sample_loads).is_empty() || revoked_preview || revoked_folders
        });
        Ok(())
    }

    /// Publish only the tokens whose audio the owner can resolve without reading an external path.
    pub fn set_sample_load_publication(
        &mut self,
        stamp: Stamp,
        allow_info: bool,
        references: &[String],
    ) -> io::Result<()> {
        self.publish_sample_loads(stamp, allow_info, references, false)
    }

    /// Publish every sample of the shared folders as loadable. The owner resolves a requested
    /// reference and reviews the load. It has no effect while no folder is shared.
    pub fn set_sample_folder_load_publication(
        &mut self,
        stamp: Stamp,
        allow_info: bool,
    ) -> io::Result<()> {
        self.publish_sample_loads(stamp, allow_info, &[], true)
    }

    fn publish_sample_loads(
        &mut self,
        stamp: Stamp,
        allow_info: bool,
        references: &[String],
        shared_folders: bool,
    ) -> io::Result<()> {
        if (allow_info && !self.toolsets.includes("instruments"))
            || ((!references.is_empty() || shared_folders)
                && !self.toolsets.includes("instruments")
                && !self.toolsets.includes("session")
                && !self.toolsets.includes("devices"))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The required devices, instruments or Session toolset is disabled",
            ));
        }
        if references.len() > Self::MAX_SAMPLE_REFERENCES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Too many sample load references",
            ));
        }
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        let mut approved = std::collections::BTreeMap::new();
        for reference in references {
            let name = catalogs
                .samples
                .as_ref()
                .and_then(|catalog| catalog.lookup(&json!(reference)).ok())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Unknown approved sample reference",
                    )
                })?
                .name
                .clone();
            approved.insert(reference.clone(), name);
        }
        let folders = catalogs
            .samples
            .clone()
            .filter(|catalog| shared_folders && catalog.has_folders());
        catalogs.host.update(|host| {
            let generation = (allow_info || !approved.is_empty() || folders.is_some())
                .then_some(stamp.generation);
            let loads_changed = (host.sample_generation, &host.sample_loads)
                != (generation, &approved)
                || host.sample_folders.as_ref().map(Arc::as_ptr)
                    != folders.as_ref().map(Arc::as_ptr);
            let changed = loads_changed || host.sample_info != allow_info;
            if loads_changed {
                host.sample_loads_revision = host.sample_loads_revision.wrapping_add(1);
            }
            if host.sample_generation != generation {
                host.sample_receipts = Arc::default();
            } else {
                Arc::make_mut(&mut host.sample_receipts).retain(|_, grants| {
                    grants.retain(|grant| match &grant.catalog_reference {
                        Some(reference) => {
                            approved.contains_key(reference)
                                || folders.as_ref().is_some_and(|folders| {
                                    folders.folder_sample_name(reference).is_some()
                                })
                        }
                        None => allow_info,
                    });
                    !grants.is_empty()
                });
            }
            host.sample_generation = generation;
            host.sample_info = allow_info;
            host.sample_loads = approved;
            host.sample_folders = folders;
            changed
        });
        Ok(())
    }

    /// The local owner's checkbox is available for the song's own samples outside a catalog grant.
    pub fn prepared_sample_sharing(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<(SampleInstrumentKind, bool)> {
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .prepared_sample_sharing(session, track)
    }

    /// Authorize the current instrument and its exact audio for this connection.
    /// This reads the file of a sample that is not in memory.
    pub fn share_prepared_sample(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        shared: bool,
    ) -> Result<(), &'static str> {
        let unread = if shared {
            let catalogs = self.catalogs.lock().expect("MCP catalog lock");
            catalogs.host.unread_sample(session, track)
        } else {
            None
        };
        // Clients wait for the lock, so a long file is read without it.
        let read = unread
            .map(|reference| crate::sample_load::read_sample(session.document(), &reference))
            .transpose()?;
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .share_prepared_sample(session, track, shared, read)
    }

    /// Publish only catalog references with audio already approved for audition by this owner.
    pub fn set_file_preview_assets(
        &mut self,
        stamp: Stamp,
        references: &[String],
    ) -> io::Result<()> {
        if !references.is_empty() && (!self.has_toolset("settings") || !self.has_toolset("library"))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Settings and library toolsets are required",
            ));
        }
        if references.len() > Self::MAX_SAMPLE_REFERENCES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Too many audition references",
            ));
        }
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        let mut names = std::collections::BTreeMap::new();
        for reference in references {
            let name = catalogs
                .samples
                .as_deref()
                .and_then(|catalog| catalog.lookup(&json!(reference)).ok())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Unknown approved sample reference",
                    )
                })?
                .name
                .clone();
            names.insert(reference.clone(), name);
        }
        let view = (!names.is_empty()).then_some(crate::preview::FilePreviewAssets {
            generation: stamp.generation,
            names,
        });
        catalogs.host.update(|host| {
            if host.file_preview.as_deref() == view.as_ref() {
                return false;
            }
            host.file_preview = view.map(Arc::new);
            true
        });
        Ok(())
    }

    /// Publish the owner's selected Mosaic sources by reference. File paths remain private.
    pub fn set_mosaic_import_publication(
        &mut self,
        stamp: Stamp,
        grants: &[crate::MosaicImportGrant],
    ) -> io::Result<()> {
        if !grants.is_empty() && !self.toolsets.includes("instruments") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The instruments toolset is disabled",
            ));
        }
        if grants.len() > 2
            || grants.iter().any(|grant| !grant.valid())
            || matches!(grants, [first, second] if first.format == second.format || first.reference == second.reference)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid Mosaic import references",
            ));
        }
        let publication = grants
            .iter()
            .map(|grant| (grant.format, (stamp.generation, grant.clone())))
            .collect();
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        catalogs.host.update(|host| {
            let changed = host.mosaic_imports != publication;
            host.mosaic_imports = publication;
            changed
        });
        Ok(())
    }

    /// Publish the font-family snapshot the owner chose to share, without querying the OS.
    pub fn set_system_fonts(&mut self, names: Option<Arc<[String]>>) -> io::Result<()> {
        let names = names.filter(|_| self.has_toolset("settings"));
        crate::preview::check_fonts(names.as_deref())?;
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        let host = &mut catalogs.host;
        if host.system_fonts.as_ref().is_some_and(|old| {
            names
                .as_ref()
                .is_none_or(|new| !Arc::ptr_eq(old, new) && old != new)
        }) {
            host.catalog_changed();
        }
        host.system_fonts = names;
        Ok(())
    }

    /// Publish an approved, path-free history view. The stamp binds it to one owner revision.
    pub fn set_project_history(
        &mut self,
        view: Option<crate::ProjectHistoryView>,
    ) -> io::Result<()> {
        if view.is_some() && !self.toolsets.includes("project") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The project toolset is disabled",
            ));
        }
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        catalogs.host.update(|host| {
            let old = host.project_history.as_deref();
            if old == view.as_ref() {
                return false;
            }
            // Every edit moves the stamp. That alone must not end approved work that may finish
            // on a newer revision: each request checks its own stamp.
            let changed = match (old, &view) {
                (Some(old), Some(new)) => {
                    old.stamp.generation != new.stamp.generation
                        || crate::ProjectHistoryView {
                            stamp: new.stamp,
                            ..old.clone()
                        } != *new
                }
                _ => true,
            };
            host.project_history = view.map(Arc::new);
            changed
        });
        Ok(())
    }

    /// Withdraw this project transport after a completed history operation. An already
    /// queued receipt can finish writing, while all earlier grants are revoked immediately.
    pub fn retire_project(mut self) {
        *self.stamp.lock().expect("MCP stamp lock") = None;
        *self.catalogs.lock().expect("MCP catalog lock") = LocalCatalogs::default();
        *self.publications.lock().expect("MCP publications lock") = Publications::default();
        self.transport_allowed.store(false, Ordering::Release);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(true);
        }
        // The worker drains the bounded set of already accepted connections.
        self.worker.take();
    }

    /// Publish the existing appearance state without reading the settings store.
    pub fn set_appearance_view(&mut self, view: Option<crate::AppearanceView>) {
        let view = view.filter(|_| self.toolsets.includes("settings"));
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .set_appearance_view(view);
    }

    /// Publish an opted-in desktop appearance and its already loaded themes together.
    pub fn set_desktop_appearance(
        &mut self,
        view: Option<(
            crate::AppearanceView,
            Arc<crate::ThemeTemplates>,
            crate::UserThemeView,
        )>,
        preview: Option<String>,
    ) {
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        let host = &mut catalogs.host;
        if let Some((appearance, templates, user_themes)) =
            view.filter(|_| self.toolsets.includes("settings"))
        {
            host.set_appearance_view(Some(appearance));
            host.set_theme_templates(Some(templates));
            host.user_theme_view = Some(user_themes);
        } else {
            host.set_appearance_view(None);
            host.set_theme_templates(None);
        }
        host.set_theme_preview(preview);
    }

    /// Capture the already shared, built-in appearance view for an approved local script.
    pub fn script_appearance_publication(&self) -> Option<crate::ThemeReadPublication> {
        self.has_toolset("settings")
            .then(|| crate::ThemeReadPublication::capture(&self.catalogs))
            .flatten()
    }

    /// Allow the appearance tools to request owner review for each change.
    pub fn set_appearance_requests_enabled(&mut self, enabled: bool) {
        let enabled = enabled && self.toolsets.includes("settings");
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| std::mem::replace(&mut host.appearance_changes, enabled) != enabled);
    }

    /// Publish built-in theme files computed from the desktop's actual palette.
    pub fn set_theme_templates(
        &mut self,
        templates: Option<Arc<crate::ThemeTemplates>>,
        preview: Option<String>,
    ) {
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        catalogs
            .host
            .set_theme_templates(templates.filter(|_| self.toolsets.includes("settings")));
        catalogs.host.set_theme_preview(preview);
    }

    /// Permit review of standalone Save As requests; clients cannot name a destination.
    pub fn set_theme_save_enabled(&mut self, enabled: bool) {
        let enabled = enabled && self.toolsets.includes("settings");
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| std::mem::replace(&mut host.theme_save, enabled) != enabled);
    }

    /// Allow offscreen PNGs. The desktop owner separately controls current workspace sharing.
    pub fn set_theme_render_enabled(&mut self, enabled: bool) {
        let enabled = enabled && self.toolsets.includes("settings");
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| std::mem::replace(&mut host.theme_render, enabled) != enabled);
    }

    /// Publish independently verified model status from the host without downloading or opening assets.
    pub fn set_model_inventory(
        &mut self,
        inventory: Option<ApprovedModelInventory>,
    ) -> io::Result<()> {
        if inventory.is_some() && (!self.toolsets.includes("ai") || !ndms_analysis::ONNX_ENABLED) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Local model tools are unavailable",
            ));
        }
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| {
                if host.models.is_some() && host.models != inventory {
                    host.catalog_changed();
                }
                std::mem::replace(&mut host.models, inventory) != inventory
                    && host.analysis_generation.is_some()
            });
        Ok(())
    }

    /// Allow reviewed use of verified models on audio clips in this project generation.
    pub fn set_analysis_requests(&mut self, stamp: Option<Stamp>) {
        let generation = stamp
            .filter(|_| {
                self.toolsets.includes("ai")
                    && ndms_analysis::ONNX_ENABLED
                    && ndms_analysis::runtime_pin().is_some()
            })
            .map(|stamp| stamp.generation);
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| {
                std::mem::replace(&mut host.analysis_generation, generation) != generation
            });
    }

    /// Publish live Session state from the owner thread, or revoke discovery with None.
    pub fn set_session_runtime(&mut self, runtime: Option<SessionRuntimeView>) -> io::Result<()> {
        if let Some(runtime) = &runtime {
            if !self.toolsets.includes("session") {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "The session toolset is disabled",
                ));
            }
            if !runtime.validate() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid Session playback view",
                ));
            }
        }
        self.catalogs.lock().expect("MCP catalog lock").session = runtime.map(Arc::new);
        Ok(())
    }

    /// Publish approved source text from the host, without accessing device files or executing it.
    pub fn set_device_sources(&mut self, entries: Vec<ApprovedDeviceSource>) -> io::Result<()> {
        if !entries.is_empty() && !self.toolsets.includes("scripting") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The scripting toolset is disabled",
            ));
        }
        if !tools::dsp_source::validate(&entries) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid approved device sources",
            ));
        }
        self.catalogs.lock().expect("MCP catalog lock").dsp_sources = entries.into();
        Ok(())
    }

    /// Opt in to reading published catalog metadata from approved local scripts for this project.
    pub fn share_catalogs_with_scripts(&mut self, generation: Option<u64>) {
        let generation = generation.filter(|_| self.has_toolset("scripting"));
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .set_script_catalogs(generation);
    }

    /// Separately opt in to edits using the plug-in catalog read grant for this project.
    pub fn share_plugin_project_edits_with_scripts(&mut self, generation: Option<u64>) {
        let generation =
            generation.filter(|_| self.has_toolset("scripting") && self.has_toolset("plugins"));
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .set_script_plugin_edits(generation);
    }

    /// Separately allow approved local scripts to apply published Browser presets.
    pub fn share_user_preset_edits_with_scripts(&mut self, generation: Option<u64>) {
        let generation =
            generation.filter(|_| self.has_toolset("scripting") && self.has_toolset("library"));
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .set_script_user_preset_edits(generation);
    }

    /// Capture only the views shared for this project and enabled in the server toolsets.
    pub fn script_live_publication(
        &self,
        session: &ProjectSession,
    ) -> Option<crate::LiveReadPublication> {
        self.script_live_with_controllers(session, None)
    }

    pub fn script_live_with_controllers(
        &self,
        session: &ProjectSession,
        views: Option<crate::ControllerReadSnapshot>,
    ) -> Option<crate::LiveReadPublication> {
        crate::LiveReadPublication::capture(&self.catalogs, session, self.toolsets, views)
    }

    /// Grant local scripts a separate, project-bound view of the shared controller input.
    pub fn share_controllers_with_scripts(&mut self, generation: Option<u64>) {
        let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
        let host = &mut catalogs.host;
        let generation =
            generation.filter(|_| host.controllers.share && self.has_toolset("scripting"));
        if host.script_controllers != generation {
            host.live_lease = Arc::default();
            host.script_controllers = generation;
        }
    }

    /// Publish meters the owner already reads from the active engine.
    pub fn set_meter_view(&mut self, view: Option<MeterView>) -> io::Result<()> {
        if let Some(view) = &view {
            view.validate()?;
        }
        let mut state = self.catalogs.lock().expect("MCP catalog lock");
        // A fresher sample does not revoke the snapshot already given to a script.
        if let Some(old) = &state.meters
            && view
                .as_ref()
                .is_none_or(|v| v.stamp != old.stamp || !old.tracks.keys().eq(v.tracks.keys()))
        {
            state.host.live_lease = Arc::default();
        }
        state.meters = view.map(Arc::new);
        Ok(())
    }

    /// Publish an approved capture device's known channels without opening or probing it.
    pub fn set_audio_input_view(&mut self, view: Option<AudioInputView>) -> io::Result<()> {
        if let Some(view) = &view {
            view.validate()?;
        }
        let mut state = self.catalogs.lock().expect("MCP catalog lock");
        if let Some(old) = &state.audio_inputs
            && view
                .as_ref()
                .is_none_or(|v| v.stamp != old.stamp || v.channels != old.channels)
        {
            state.host.live_lease = Arc::default();
        }
        state.audio_inputs = view.map(Arc::new);
        Ok(())
    }

    /// MIDI routing is private to MCP unless the owner separately enables local scripts.
    pub fn set_midi_route_view(&mut self, view: Option<crate::MidiRouteView>) {
        self.set_midi_route_view_and_scripts(view, crate::ScriptMidiAccess::None);
    }

    pub fn set_midi_route_view_and_scripts(
        &mut self,
        view: Option<crate::MidiRouteView>,
        access: crate::ScriptMidiAccess,
    ) {
        use crate::ScriptMidiAccess;
        let view = view
            .filter(|_| self.toolsets.includes("mixer") || self.toolsets.includes("arrangement"));
        let output = view.as_ref().and_then(|routing| {
            if access == ScriptMidiAccess::None
                || !self.has_toolset("arrangement")
                || !self.has_toolset("scripting")
            {
                return None;
            }
            // The script grant identifies one output only. Never pick a sibling implicitly.
            let [port] = routing.selected_outputs.as_slice() else {
                return None;
            };
            let access = if port.allow_edit || access == ScriptMidiAccess::Suspended {
                access
            } else {
                ScriptMidiAccess::List
            };
            let scoped = crate::SelectedMidiOutput {
                project_uid: port.project_uid.clone(),
                handle: port.handle,
                name: port.name.clone(),
                allow_edit: false,
            };
            Some((routing.generation, scoped, access))
        });
        let mut state = self.catalogs.lock().expect("MCP catalog lock");
        if state.host.script_output != output {
            if let Some((generation, port, access)) = &state.host.script_output {
                let suspension = output.as_ref().is_some_and(|(next, selected, mode)| {
                    generation == next
                        && port == selected
                        && matches!(
                            (access, mode),
                            (ScriptMidiAccess::Edit, ScriptMidiAccess::Suspended)
                                | (ScriptMidiAccess::Suspended, ScriptMidiAccess::Edit)
                        )
                });
                if !suspension {
                    state.host.live_lease = Arc::default();
                }
                state.host.midi_edit_lease = Arc::default();
            }
            state.host.script_output = output;
        }
        state.midi_routes = view.map(Arc::new);
    }

    /// Publish how many events the outputs shared with MCP lost, by External MIDI track.
    pub fn set_midi_output_drops(&mut self, dropped: BTreeMap<TrackId, u64>) {
        let mut state = self.catalogs.lock().expect("MCP catalog lock");
        if *state.midi_dropped != dropped {
            state.midi_dropped = Arc::new(dropped);
        }
    }

    /// Set the active render rate for consolidation on the owner thread.
    pub fn set_consolidation_sample_rate(&mut self, generation: u64, rate: Option<u32>) {
        self.consolidation_sample_rate = rate
            .and_then(NonZeroU32::new)
            .map(|rate| (generation, rate));
    }

    /// Publish diagnostics already measured by the engine or host.
    pub fn set_engine_diagnostics(
        &mut self,
        view: Option<EngineDiagnosticsView>,
    ) -> io::Result<()> {
        if let Some(view) = view {
            view.validate()?;
        }
        let mut state = self.catalogs.lock().expect("MCP catalog lock");
        if let Some(old) = state.diagnostics
            && view.is_none_or(|v| {
                v.stamp != old.stamp || (old.cpu_load.is_some() && v.cpu_load.is_none())
            })
        {
            state.host.live_lease = Arc::default();
        }
        state.host.midi_effects = None;
        state.host.instruments = None;
        state.diagnostics = view;
        Ok(())
    }

    /// Attach MIDI activity to this diagnostics publication. Publishing new diagnostics revokes it.
    pub fn set_midi_effect_reader(
        &mut self,
        stamp: Stamp,
        read: impl Fn(&ProjectSession, TrackId, usize) -> Option<ndms_midi_effects::MidiEffectObserver>
        + Send
        + Sync
        + 'static,
    ) {
        let mut state = self.catalogs.lock().expect("MCP catalog lock");
        if state.diagnostics.is_some_and(|view| view.stamp == stamp) {
            state.host.midi_effects = Some((stamp, Arc::new(read)));
        }
    }

    /// Attach running instruments to this diagnostics publication. Publishing new diagnostics revokes them.
    /// `playing` is the transport state the audio callback has applied. Readings stop at the next Play or Stop.
    pub fn set_instrument_reader(
        &mut self,
        stamp: Stamp,
        playing: bool,
        read: impl Fn(&ProjectSession, TrackId) -> Option<ndms_instruments::InstrumentScope>
        + Send
        + Sync
        + 'static,
    ) {
        let mut state = self.catalogs.lock().expect("MCP catalog lock");
        if let Some(view) = state.diagnostics.filter(|view| view.stamp == stamp) {
            state.host.instruments = Some(crate::host_request::InstrumentView {
                stamp,
                playing,
                sample_rate: view.sample_rate,
                read: Arc::new(read),
            });
        }
    }

    /// Report the files loaded and in total for a track's Mosaic while its graph is prepared.
    /// The counts apply to this revision only.
    pub fn set_mosaic_loading(&mut self, loading: Option<(Stamp, TrackId, [usize; 2])>) {
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .mosaic_loading = loading;
    }

    /// Separately authorize control of monitoring previously approved record input.
    pub fn enable_monitor_control(&mut self, enabled: bool) {
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .monitor_control = enabled;
    }

    /// Approve the live controller operations the owner can actually service.
    pub fn set_controller_grants(&mut self, grants: crate::ControllerGrants) {
        let grants = if self.has_toolset("controllers") {
            grants
        } else {
            Default::default()
        };
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| {
                if host.controllers == grants {
                    return false;
                }
                if !grants.share && host.script_controllers.take().is_some() {
                    host.live_lease = Arc::default();
                }
                host.controllers = grants;
                true
            });
    }

    /// Grant built-in device actions for one owner-selected project generation.
    pub fn set_device_actions_generation(&mut self, generation: Option<u64>) {
        let generation = generation.filter(|_| {
            ["devices", "instruments", "plugins"]
                .into_iter()
                .any(|group| self.toolsets.includes(group))
        });
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| {
                std::mem::replace(&mut host.device_actions_generation, generation) != generation
            });
    }

    /// Publish the current graph's insert meters for get_device_state. An empty list clears them.
    pub fn set_effect_observers(
        &mut self,
        stamp: Stamp,
        observers: impl IntoIterator<Item = (ndms_session::DeviceId, f64, ndms_effects::EffectObserver)>,
    ) {
        let readings = tools::device::EffectReadings {
            stamp,
            effects: observers
                .into_iter()
                .map(|(id, rate, observer)| (id, (rate, observer)))
                .collect(),
        };
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .effect_readings = (!readings.effects.is_empty()).then(|| Arc::new(readings));
    }

    /// Publish only the Session operations the owner can execute through its current engine.
    pub fn set_session_actions(&mut self, actions: &[SessionActionKind]) {
        let allowed = self.toolsets.includes("session");
        let actions = actions.iter().copied().filter(|_| allowed).collect();
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|gates| {
                if gates.session == actions {
                    return false;
                }
                gates.session = actions;
                true
            });
    }

    /// Publish the current generation only while the owner permits Rhythm previews.
    pub fn set_rhythm_audition(&mut self, generation: Option<u64>) {
        let generation = generation.filter(|_| self.toolsets.includes("instruments"));
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| {
                std::mem::replace(&mut host.rhythm_audition_generation, generation) != generation
            });
    }

    /// Offer review of requests to render and load bundled factory kit recipes.
    pub fn set_factory_kit_requests_enabled(&mut self, enabled: bool) {
        let enabled = enabled && self.toolsets.includes("instruments");
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| std::mem::replace(&mut host.factory_kit_requests, enabled) != enabled);
    }

    /// Offer owner confirmation for take controls and selected Session recording tools.
    pub fn set_recorder_requests_enabled(&mut self, enabled: bool) {
        let take_controls = enabled && self.toolsets.includes("core");
        let enabled = enabled && self.toolsets.includes("session");
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|gates| {
                let changed = gates.recorder != enabled || gates.take_controls != take_controls;
                gates.recorder = enabled;
                gates.take_controls = take_controls;
                changed
            });
    }

    /// Publish the host's current MIDI loop recording preference.
    pub fn set_loop_record_mode_view(&mut self, replace: bool) {
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .loop_record_replace = replace;
    }

    /// Enable requests that require the owner to confirm and choose an export destination.
    pub fn set_export_requests_enabled(&mut self, enabled: bool) {
        let enabled = enabled && self.toolsets.includes("export");
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|gates| std::mem::replace(&mut gates.export, enabled) != enabled);
    }

    /// Also share hosted effect parameter metadata and lane creation with direct local scripts.
    pub fn share_hosted_automation_with_scripts(&mut self, generation: Option<u64>) {
        let generation =
            generation.filter(|_| self.has_toolset("arrangement") && self.has_toolset("scripting"));
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .set_script_hosted_automation(generation);
    }

    /// Publish explicit automation grants, scoped to the delivered owner revision.
    pub fn set_automation_tools(
        &mut self,
        stamp: Stamp,
        reenable: bool,
        hosted: Vec<crate::ApprovedHostedAutomation>,
    ) {
        let next = (self.has_toolset("arrangement") && (reenable || !hosted.is_empty())).then_some(
            crate::automation_controls::AutomationPublication {
                stamp,
                reenable,
                hosted,
            },
        );
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .set_automation(next);
    }

    /// Share only already-approved plug-in metadata for one project. Catalog indices are retired
    /// whenever publication changes, so an older request cannot select a different binary.
    pub fn set_plugin_catalog(
        &mut self,
        generation: u64,
        plugins: Option<Vec<crate::ApprovedPlugin>>,
        permissions: crate::PluginPermissions,
    ) {
        let plugins = plugins.filter(|_| self.toolsets.includes("plugins"));
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|gates| {
                let Some(mut plugins) = plugins else {
                    if gates.plugins.is_some() {
                        gates.catalog_changed();
                    }
                    return gates.plugins.take().is_some();
                };
                plugins.sort_by_cached_key(|entry| entry.id().to_string());
                if gates.plugins.as_ref().is_some_and(|published| {
                    published.generation == generation
                        && published.plugins == plugins
                        && published.permissions == permissions
                }) {
                    return false;
                }
                if gates.plugins.is_some() {
                    gates.catalog_changed();
                }
                let unique = plugins.windows(2).all(|pair| pair[0].id() != pair[1].id());
                if !unique || plugins.len() > 4096 {
                    return gates.plugins.take().is_some();
                }
                let Some(next_index) = gates.next_plugin_index.checked_add(plugins.len() as i32)
                else {
                    return gates.plugins.take().is_some();
                };
                gates.plugins = Some(Arc::new(crate::plugin_tools::PluginPublication::new(
                    generation,
                    plugins,
                    permissions,
                    gates.next_plugin_index,
                )));
                gates.next_plugin_index = next_index;
                true
            });
    }

    /// Share verified registry references independently of installation and removal grants.
    pub fn set_skill_source(&mut self, source: Option<crate::SkillSource>) {
        self.catalogs.lock().expect("MCP catalog lock").skills = source
            .filter(|_| self.toolsets.includes("skills"))
            .map(Arc::new);
    }

    /// Publish catalog metadata the owner already loaded. Wire clients cannot refresh sources.
    pub fn set_download_catalog(&mut self, catalog: Option<DownloadCatalog>) {
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|gates| {
                if gates.catalog.as_deref() == catalog.as_ref() {
                    return false;
                }
                if gates.catalog.is_some() {
                    gates.catalog_changed();
                }
                gates.catalog = catalog.map(Arc::new);
                true
            });
    }

    /// Permit requests for explicit per-operation installation or removal approval.
    pub fn set_download_requests_enabled(&mut self, enabled: bool) {
        self.set_download_request_permissions(enabled, enabled);
    }

    /// Scope discovery and approval requests separately for installation and removal.
    pub fn set_download_request_permissions(&mut self, install: bool, remove: bool) {
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|gates| {
                let changed = gates.download_install != install || gates.download_remove != remove;
                gates.download_install = install;
                gates.download_remove = remove;
                changed
            });
    }

    /// Publish playback controls after the owner has installed a working transport callback.
    pub fn enable_transport_commands(&mut self, enabled: bool) {
        // A stop under review was offered with the earlier grant.
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|_| self.transport_allowed.swap(enabled, Ordering::AcqRel) != enabled);
    }

    /// Dispatches queued requests against the owner thread's project. Returns true after an edit.
    pub fn poll(&mut self, session: &mut ProjectSession) -> bool {
        self.poll_with_transport(session, TransportView::default())
    }

    pub fn poll_with_transport(
        &mut self,
        session: &mut ProjectSession,
        transport: TransportView,
    ) -> bool {
        self.poll_with_user_tools(session, transport, |session, request| {
            request.finish(
                Err("User tool owner is unavailable".into()),
                session.stamp(),
            );
        })
    }

    /// The owner must recheck its approval and the expected stamp before committing staged work.
    pub fn poll_with_user_tools(
        &mut self,
        session: &mut ProjectSession,
        transport: TransportView,
        invoke: impl FnMut(&mut ProjectSession, UserToolInvocation),
    ) -> bool {
        self.poll_with_handlers(
            session,
            transport,
            |_, _| Err("Transport owner is unavailable".into()),
            invoke,
        )
    }

    /// Apply playback commands and approved user calls on the same owner thread as project edits.
    pub fn poll_with_handlers(
        &mut self,
        session: &mut ProjectSession,
        transport: TransportView,
        playback: impl FnMut(&ProjectSession, TransportCommand) -> Result<TransportView, String>,
        invoke: impl FnMut(&mut ProjectSession, UserToolInvocation),
    ) -> bool {
        self.poll_with_host_requests(session, transport, playback, invoke, |session, request| {
            request.finish(Err(HostRequestError::Unavailable), session.stamp());
        })
    }

    /// Dispatch owner-mediated requests without blocking the owner while awaiting a receipt.
    pub fn poll_with_host_requests(
        &mut self,
        session: &mut ProjectSession,
        transport: TransportView,
        mut playback: impl FnMut(&ProjectSession, TransportCommand) -> Result<TransportView, String>,
        invoke: impl FnMut(&mut ProjectSession, UserToolInvocation),
        host: impl FnMut(&mut ProjectSession, HostRequest),
    ) -> bool {
        self.poll_with_owner_transport(
            session,
            transport,
            false,
            |session, command| playback(session, command),
            invoke,
            host,
        )
    }

    /// Let the project owner commit pending automation before moving the transport.
    pub fn poll_with_owner_transport(
        &mut self,
        session: &mut ProjectSession,
        transport: TransportView,
        automation_recording: bool,
        mut playback: impl FnMut(&mut ProjectSession, TransportCommand) -> Result<TransportView, String>,
        invoke: impl FnMut(&mut ProjectSession, UserToolInvocation),
        host: impl FnMut(&mut ProjectSession, HostRequest),
    ) -> bool {
        self.poll_with_project_owner(
            session,
            transport,
            automation_recording,
            |session, transport, command| match command {
                ProjectOwnerCommand::Transport(command) => {
                    *transport = playback(session, command)?;
                    Ok(())
                }
                ProjectOwnerCommand::DeviceParameters(_) if automation_recording => {
                    Err("Finish the automation recording before editing device parameters.".into())
                }
                ProjectOwnerCommand::DeviceParameters(edit) => {
                    edit.commit(session, None, |_| false)
                }
                ProjectOwnerCommand::Tempo(bpm) => tools::set_tempo(session, bpm),
            },
            invoke,
            host,
        )
    }

    /// Run transport and device parameter transactions on the project owner thread.
    pub fn poll_with_project_owner(
        &mut self,
        session: &mut ProjectSession,
        transport: TransportView,
        automation_recording: bool,
        owner: impl FnMut(
            &mut ProjectSession,
            &mut TransportView,
            ProjectOwnerCommand,
        ) -> Result<(), String>,
        invoke: impl FnMut(&mut ProjectSession, UserToolInvocation),
        host: impl FnMut(&mut ProjectSession, HostRequest),
    ) -> bool {
        self.poll_owner(
            session,
            transport,
            owner,
            invoke,
            host,
            if automation_recording {
                Recording::Automation
            } else {
                Recording::Idle
            },
        )
    }

    /// Answer reads and the controls of Session playback and recording during a take. The owner
    /// says which clock edits the take `follows` and answers Play and Seek.
    pub fn poll_during_session_recording(
        &mut self,
        session: &mut ProjectSession,
        transport: TransportView,
        follows: impl Fn(&ProjectSession, &Command) -> bool,
        mut owner: impl FnMut(
            &mut ProjectSession,
            &mut TransportView,
            ProjectOwnerCommand,
        ) -> Result<(), String>,
        host: impl FnMut(&mut ProjectSession, HostRequest),
    ) {
        self.poll_owner(
            session,
            transport,
            |session, transport, command| match command {
                ProjectOwnerCommand::Tempo(bpm) => tools::set_tempo(session, bpm),
                other => owner(session, transport, other),
            },
            |session, request| {
                request.finish(Err("Session recording is active".into()), session.stamp())
            },
            host,
            Recording::Session { follows: &follows },
        );
    }

    /// Answer reads, Play, Stop and Seek while a Strata loop records or is being stored. The owner
    /// reviews a stop that would end the loop, so `open` says whether it still records.
    pub fn poll_during_loop_recording(
        &mut self,
        session: &mut ProjectSession,
        transport: TransportView,
        open: bool,
        owner: impl FnMut(
            &mut ProjectSession,
            &mut TransportView,
            ProjectOwnerCommand,
        ) -> Result<(), String>,
        host: impl FnMut(&mut ProjectSession, HostRequest),
    ) {
        self.poll_owner(
            session,
            transport,
            owner,
            |session, request| request.finish(Err(LOOP_RECORDING.into()), session.stamp()),
            host,
            Recording::Loop { open },
        );
    }

    /// Only the owner thread knows that a take is live, so this is where `stop` turns into a
    /// request to stop playback and finish the recording.
    fn review_take_stop(&self, target: &mut Target) {
        let catalogs = self.catalogs.lock().expect("MCP catalog lock");
        if let Target::Builtin(tool) = *target
            && stops_transport(target)
            && catalogs.host.enabled(tool.name)
            && self.transport_allowed.load(Ordering::Acquire)
        {
            *target = Target::Host {
                tool,
                action: HostAction::Recorder(crate::RecorderAction::StopTransport),
                version: catalogs.host.version,
            };
        }
    }

    fn poll_owner(
        &mut self,
        session: &mut ProjectSession,
        mut transport: TransportView,
        mut owner: impl FnMut(
            &mut ProjectSession,
            &mut TransportView,
            ProjectOwnerCommand,
        ) -> Result<(), String>,
        mut invoke: impl FnMut(&mut ProjectSession, UserToolInvocation),
        mut host: impl FnMut(&mut ProjectSession, HostRequest),
        recording: Recording<'_>,
    ) -> bool {
        let before = session.stamp();
        self.catalogs
            .lock()
            .expect("MCP catalog lock")
            .host
            .update(|host| {
                let device_actions_changed = host
                    .device_actions_generation
                    .is_some_and(|generation| generation != before.generation);
                if device_actions_changed {
                    host.device_actions_generation = None;
                }
                let analysis_changed = host
                    .analysis_generation
                    .is_some_and(|generation| generation != before.generation);
                if analysis_changed {
                    host.analysis_generation = None;
                }
                let preview_changed = host
                    .file_preview
                    .as_ref()
                    .is_some_and(|preview| preview.generation != before.generation);
                if preview_changed {
                    host.file_preview = None;
                }
                let rhythm_audition_changed = host
                    .rhythm_audition_generation
                    .is_some_and(|generation| generation != before.generation);
                if rhythm_audition_changed {
                    host.rhythm_audition_generation = None;
                }
                let history_changed = host
                    .project_history
                    .as_ref()
                    .is_some_and(|view| view.stamp.generation != before.generation);
                if history_changed {
                    host.project_history = None;
                }
                let plugins_changed = host
                    .plugins
                    .as_ref()
                    .is_some_and(|plugins| plugins.generation != before.generation);
                if plugins_changed {
                    host.catalog_changed();
                    host.plugins = None;
                }
                let mosaic_count = host.mosaic_imports.len();
                host.mosaic_imports
                    .retain(|_, (generation, _)| *generation == before.generation);
                let mosaic_changed = mosaic_count != host.mosaic_imports.len();
                if host
                    .sample_generation
                    .is_none_or(|generation| generation == before.generation)
                {
                    return device_actions_changed
                        || history_changed
                        || analysis_changed
                        || plugins_changed
                        || mosaic_changed
                        || preview_changed
                        || rhythm_audition_changed;
                }
                host.sample_generation = None;
                host.sample_info = false;
                host.sample_loads.clear();
                host.sample_folders = None;
                host.sample_receipts = Arc::default();
                true
            });
        *self.stamp.lock().expect("MCP stamp lock") = Some(before);
        for _ in 0..QUEUE_CAPACITY {
            let Ok(mut pending) = self.queue.try_recv() else {
                break;
            };
            if !pending.claimed.swap(true, Ordering::AcqRel) && !pending.reply.is_closed() {
                // Nota runs tools on its UI thread, so an edit that the owner makes before a
                // call's turn never refuses the call. A call that names no revision acts on the
                // project as it is now, and its review shows this revision. It stays bound to
                // the project that was open when it arrived.
                let now = session.stamp();
                if let Some(seen) = &mut pending.observed
                    && seen.generation == now.generation
                {
                    *seen = now;
                }
                pending
                    .progress
                    .accept(pending.call.expected.or(pending.observed));
                if matches!(
                    recording,
                    Recording::Session { .. } | Recording::Loop { open: true }
                ) {
                    self.review_take_stop(&mut pending.call.target);
                }
                let refused = match recording {
                    Recording::Session { follows } => {
                        (!(allowed_during_session_recording(&pending.call.target)
                            || clock_edit(&pending.call)
                                .is_some_and(|edit| follows(session, &edit))))
                        .then_some(SESSION_RECORDING)
                    }
                    Recording::Loop { open } => {
                        (!allowed_during_loop_recording(&pending.call.target, open))
                            .then_some(LOOP_RECORDING)
                    }
                    Recording::Idle | Recording::Automation => None,
                };
                if let Some(reason) = refused {
                    let _ = pending.reply.send(protocol::tool_response(
                        pending.call.id,
                        Err(reason.into()),
                        Some(session.stamp()),
                    ));
                    continue;
                }
                // Only the owner can resolve the device. Carry the publication observed at
                // dispatch so requests queued before a grant change cannot use its replacement.
                if let Target::Builtin(tool) | Target::Automation(tool, _) = &pending.call.target
                    && matches!(
                        tool.name,
                        "describe_device"
                            | "get_device_state"
                            | "set_device_params"
                            | "add_macro_mapping"
                            | "add_effect_rack_mapping"
                    )
                    && matches!(recording, Recording::Idle)
                {
                    let catalog = self
                        .catalogs
                        .lock()
                        .expect("MCP catalog lock")
                        .host
                        .plugins
                        .clone();
                    if let Some(action) = catalog.as_ref().and_then(|catalog| {
                        crate::PluginParameterRequest::resolve(
                            tool.name,
                            &pending.call.arguments,
                            session,
                            catalog,
                            transport.playing,
                        )
                    }) {
                        pending.call.target = Target::Host {
                            tool,
                            action: HostAction::PluginParameters(Box::new(action)),
                            version: pending.host_version,
                        };
                    }
                }
                match pending.call.target {
                    Target::Builtin(_) | Target::Automation(_, _) | Target::Sidechain(_, _) => {
                        let mut published = self.catalogs.lock().expect("MCP catalog lock").clone();
                        published.automation_recording = matches!(recording, Recording::Automation);
                        let consolidation_sample_rate = self
                            .consolidation_sample_rate
                            .filter(|(generation, _)| *generation == session.stamp().generation)
                            .map_or(48_000, |(_, rate)| rate.get());
                        let response = pending.call.run(
                            session,
                            &mut transport,
                            pending.observed,
                            &published,
                            consolidation_sample_rate,
                            |session, transport, command| {
                                if matches!(&command, ProjectOwnerCommand::Transport(_))
                                    && !self.transport_allowed.load(Ordering::Acquire)
                                {
                                    return Err("Transport commands are disabled".into());
                                }
                                owner(session, transport, command)
                            },
                        );
                        *self.stamp.lock().expect("MCP stamp lock") = Some(session.stamp());
                        let _ = pending.reply.send(response);
                    }
                    Target::Host {
                        tool,
                        action,
                        version,
                    } => {
                        let stamp = session.stamp();
                        let verified = pending.call.expected.or(pending.observed) == Some(stamp);
                        if let HostAction::DeviceAction(action) = &action
                            && verified
                        {
                            let approved = self
                                .catalogs
                                .lock()
                                .expect("MCP catalog lock")
                                .host
                                .device_actions_generation
                                == Some(stamp.generation);
                            let result = if approved {
                                action.target(session).map(|_| ())
                            } else {
                                Err("Device actions are disabled for this project".into())
                            };
                            if let Err(error) = result {
                                let _ = pending.reply.send(protocol::tool_response(
                                    pending.call.id,
                                    Err(error),
                                    Some(stamp),
                                ));
                                continue;
                            }
                        }
                        let valid = match &action {
                            HostAction::Session(action) => valid_session_action(session, *action),
                            HostAction::Recorder(action) => valid_recorder_action(session, *action),
                            HostAction::SampleLoad(action) => match action.destination {
                                crate::SampleDestination::SessionAudioSlot { track, scene } => {
                                    let manifest = session.document().manifest();
                                    session.track_index(track).is_some_and(|index| {
                                        manifest["tracks"][index]["type"].as_u64().unwrap_or(0) == 0
                                    }) && tools::launcher::scene_exists(manifest, scene)
                                }
                                _ => true,
                            },
                            _ => true,
                        };
                        if !verified || !valid {
                            let message = if verified {
                                "Unknown Session track or scene"
                            } else {
                                "Stale project generation or revision. Read get_overview and retry."
                            };
                            let _ = pending.reply.send(protocol::tool_response(
                                pending.call.id,
                                Err(message.into()),
                                Some(stamp),
                            ));
                            continue;
                        }
                        if let HostAction::PluginEditor(action) = action
                            && !self
                                .catalogs
                                .lock()
                                .expect("MCP catalog lock")
                                .host
                                .plugins
                                .as_ref()
                                .is_some_and(|plugins| {
                                    plugins.generation == stamp.generation
                                        && plugins.target(action.address, session).is_ok()
                                })
                        {
                            let _ = pending.reply.send(protocol::tool_response(
                                pending.call.id,
                                Err("The editor target has no published approval".into()),
                                Some(stamp),
                            ));
                            continue;
                        }
                        let request = HostRequest {
                            analysis: pending.analysis,
                            rpc_id: pending.call.id,
                            tool: tool.name,
                            action,
                            stamp,
                            version,
                            publications: self.catalogs.clone(),
                            owner_stamp: self.stamp.clone(),
                            progress: pending.progress,
                            reply: pending.reply,
                        };
                        if request.is_cancelled() {
                            request.finish(Err(HostRequestError::Disconnected), stamp);
                        } else {
                            host(session, request);
                            *self.stamp.lock().expect("MCP stamp lock") = Some(session.stamp());
                        }
                    }
                    Target::User { name, version } => {
                        let stamp = session.stamp();
                        if pending.call.expected.or(pending.observed) != Some(stamp) {
                            let _ = pending.reply.send(protocol::tool_response(pending.call.id,
                                Err("Stale project generation or revision. Read get_overview and retry.".into()), Some(stamp)));
                            continue;
                        }
                        let request = UserToolInvocation {
                            rpc_id: pending.call.id,
                            name,
                            arguments: pending.call.arguments,
                            stamp,
                            transport,
                            loop_record_replace: self
                                .catalogs
                                .lock()
                                .expect("MCP catalog lock")
                                .loop_record_replace,
                            version,
                            publications: self.publications.clone(),
                            owner_stamp: self.stamp.clone(),
                            reply: pending.reply,
                        };
                        if request.is_cancelled() {
                            request.finish(Err("User tool publication changed".into()), stamp);
                        } else {
                            invoke(session, request);
                            *self.stamp.lock().expect("MCP stamp lock") = Some(session.stamp());
                        }
                    }
                }
            }
        }
        session.stamp() != before
    }
}

const SESSION_RECORDING: &str =
    "Only reads, Session playback and recording controls are available during an active take";
const LOOP_RECORDING: &str =
    "Only reads, play, stop and seek are available while Strata records a loop";

fn stops_transport(target: &Target) -> bool {
    matches!(target, Target::Builtin(tool)
        if tool.access == crate::tools::Access::Transport && tool.name == "stop")
}

fn allowed_during_loop_recording(target: &Target, open: bool) -> bool {
    reads(target)
        || match target {
            Target::Builtin(tool) if tool.access == crate::tools::Access::Transport => {
                matches!(tool.name, "play" | "seek") || tool.name == "stop" && !open
            }
            Target::Host {
                action:
                    HostAction::Recorder(crate::RecorderAction::StopTransport)
                    | HostAction::FilePreview(crate::FilePreviewAction::Stop),
                ..
            } => true,
            _ => false,
        }
}

fn reads(target: &Target) -> bool {
    use crate::tools::Access;
    match target {
        Target::Builtin(tool) | Target::Automation(tool, _) | Target::Sidechain(tool, _) => {
            matches!(
                tool.access,
                Access::Read
                    | Access::Reference
                    | Access::Samples
                    | Access::Models
                    | Access::SessionView
                    | Access::DspSource
                    | Access::ScriptView
                    | Access::Meters
                    | Access::AudioInputs
                    | Access::Diagnostics
                    | Access::CpuLoad
                    | Access::DownloadCatalog
                    | Access::PluginRead
                    | Access::SampleInstrumentInfo
            )
        }
        _ => false,
    }
}

/// The edit of the clock or the click that a request makes. The screen offers these in a take.
fn clock_edit(call: &Call) -> Option<Command> {
    let Target::Builtin(tool) = &call.target else {
        return None;
    };
    tools::clock_command(tool.name, &call.arguments)
}

fn allowed_during_session_recording(target: &Target) -> bool {
    match target {
        // The owner knows whether these leave the take as it is.
        Target::Builtin(tool) if tool.access == crate::tools::Access::Transport => {
            matches!(tool.name, "play" | "seek")
        }
        Target::Host {
            action:
                HostAction::Recorder(
                    crate::RecorderAction::RecordSlot { .. }
                    | crate::RecorderAction::Stop
                    | crate::RecorderAction::StopSlot { .. }
                    | crate::RecorderAction::StopTransport
                    | crate::RecorderAction::RetryTake
                    | crate::RecorderAction::SetLoopRecordMode { .. },
                ),
            ..
        }
        | Target::Host {
            action: HostAction::Session(_) | HostAction::FilePreview(crate::FilePreviewAction::Stop),
            ..
        } => true,
        _ => reads(target),
    }
}

fn valid_recorder_action(session: &ProjectSession, action: crate::RecorderAction) -> bool {
    use crate::RecorderAction::*;
    let scene = |scene| tools::launcher::scene_exists(session.document().manifest(), scene);
    match action {
        RecordSlot {
            track,
            scene: target,
        } => session.track_index(track).is_some() && scene(target),
        RecordScene { scene: target } => scene(target),
        CaptureScene { at } => tools::launcher::can_insert_scene(session.document().manifest(), at),
        StopSlot { track } => session.track_index(track).is_some(),
        Stop | StopTransport | RetryTake | SetLoopRecordMode { .. } => true,
    }
}

fn valid_session_action(session: &ProjectSession, action: SessionAction) -> bool {
    let (track, scene) = match action {
        SessionAction::LaunchScene { scene }
        | SessionAction::CancelScene { scene }
        | SessionAction::StopScene { scene } => (None, Some(scene)),
        SessionAction::LaunchSlot { track, scene, .. }
        | SessionAction::ReleaseSlot { track, scene }
        | SessionAction::CancelSlot { track, scene } => (Some(track), Some(scene)),
        SessionAction::StopSlot { track } => (Some(track), None),
        SessionAction::BackToArrangement { track } => (track, None),
        SessionAction::StopAll => (None, None),
    };
    let manifest = session.document().manifest();
    let track_ok = track.is_none_or(|track| {
        session.track_index(track).is_some_and(|index| {
            let track_kind = manifest["tracks"][index]["type"].as_u64().unwrap_or(0);
            matches!(track_kind, 0 | 1)
                || (track_kind == 3 && matches!(action, SessionAction::CancelSlot { .. }))
        })
    });
    track_ok && scene.is_none_or(|scene| tools::launcher::scene_exists(manifest, scene))
}

impl Drop for McpServer {
    fn drop(&mut self) {
        {
            let mut catalogs = self.catalogs.lock().expect("MCP catalog lock");
            catalogs.samples = None;
            catalogs.host.live_lease = Arc::default();
            catalogs.host.set_script_catalogs(None);
            catalogs.meters = None;
            catalogs.audio_inputs = None;
            catalogs.diagnostics = None;
            catalogs.host.midi_effects = None;
            catalogs.host.instruments = None;
            catalogs.host.mosaic_loading = None;
            catalogs.host.set_appearance_view(None);
        }
        *self.stamp.lock().expect("MCP stamp lock") = None;
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(false);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn serve(
    listener: tokio::net::TcpListener,
    state: HttpState,
    mut stopped: oneshot::Receiver<bool>,
) {
    let connections = Arc::new(Semaphore::new(16));
    loop {
        tokio::select! {
            biased;
            drain = &mut stopped => {
                drop(listener);
                if drain == Ok(true) {
                    let _ = timeout(Duration::from_secs(1), connections.acquire_many(16)).await;
                }
                break;
            },
            connection = listener.accept() => {
                let Ok((mut stream, peer)) = connection else { break };
                let Ok(slot) = connections.clone().try_acquire_owned() else { continue };
                if !peer.ip().is_loopback() {
                    continue;
                }
                let state = HttpState { analysis: AnalysisStart::default(), ..state.clone() };
                tokio::spawn(async move {
                    let _slot = slot;
                    let handler = service_fn(|request| handle(request, state.clone()));
                    let mut http = http1::Builder::new();
                    http.timer(TokioTimer::new())
                        .header_read_timeout(DEADLINE)
                        .max_buf_size(16 * 1024)
                        .keep_alive(false);
                    let reply = http.serve_connection(TokioIo::new(&mut stream), handler);
                    let replied = tokio::select! {
                        result = reply => result.is_ok(),
                        _ = state.analysis.deadline(CONNECTION_DEADLINE, STANDARD_FINISH_DEADLINE) => false,
                    };
                    if replied {
                        // Hyper closed the write half. Unread request bytes can reset the reply on close.
                        let mut rest = stream.take(MAX_BODY as u64 + 1);
                        let mut sink = tokio::io::sink();
                        let _ = timeout(Duration::from_millis(100), tokio::io::copy(&mut rest, &mut sink)).await;
                    }
                });
            }
        }
    }
}

async fn handle(request: Request<Incoming>, state: HttpState) -> Result<Reply, Infallible> {
    Ok(handle_request(request, state).await)
}

async fn handle_request(request: Request<Incoming>, state: HttpState) -> Reply {
    let headers = request.headers();
    let ip_host = state.addr.to_string();
    let localhost = format!("localhost:{}", state.addr.port());
    if !single_header(headers, header::HOST.as_str()).is_ok_and(|value| {
        value.is_some_and(|host| host == ip_host || host.eq_ignore_ascii_case(&localhost))
    }) {
        return empty(StatusCode::FORBIDDEN);
    }
    if !single_header(headers, header::ORIGIN.as_str()).is_ok_and(|value| {
        value.is_none_or(|origin| {
            origin == format!("http://{ip_host}") || origin == format!("http://{localhost}")
        })
    }) {
        return empty(StatusCode::FORBIDDEN);
    }
    if !matches!(request.uri().path(), "/" | "/mcp") || request.uri().query().is_some() {
        return empty(StatusCode::NOT_FOUND);
    }
    if request.method() != Method::POST {
        let mut response = empty(StatusCode::METHOD_NOT_ALLOWED);
        response
            .headers_mut()
            .insert(header::ALLOW, header::HeaderValue::from_static("POST"));
        return response;
    }
    if !single_header(headers, "mcp-protocol-version")
        .is_ok_and(|value| value.is_none_or(protocol::supported_version))
    {
        return empty(StatusCode::BAD_REQUEST);
    }
    if !single_header(headers, header::CONTENT_TYPE.as_str()).is_ok_and(|value| {
        value.is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|item| item.trim().eq_ignore_ascii_case("application/json"))
        })
    }) {
        return empty(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let accepts = |mime| {
        headers.get_all(header::ACCEPT).iter().any(|value| {
            value.to_str().is_ok_and(|value| {
                value.split(',').any(|item| {
                    item.split(';').next().is_some_and(|item| {
                        let item = item.trim();
                        item == mime || item == "*/*"
                    })
                })
            })
        })
    };
    let json = !headers.contains_key(header::ACCEPT) || accepts("application/json");
    let sse = !json && accepts("text/event-stream");
    if !json && !sse {
        return empty(StatusCode::NOT_ACCEPTABLE);
    }
    let observed = *state.stamp.lock().expect("MCP stamp lock");
    let limit = {
        let catalogs = state.catalogs.lock().expect("MCP catalog lock");
        let plugins = catalogs.host.plugins.as_ref();
        if plugins.is_some_and(|plugins| plugins.enabled("set_plugin_state")) {
            MAX_STATE_BODY
        } else {
            MAX_BODY
        }
    };
    let body = match timeout(DEADLINE, Limited::new(request.into_body(), limit).collect()).await {
        Ok(Ok(body)) => body.to_bytes(),
        Ok(Err(error)) if error.is::<http_body_util::LengthLimitError>() => {
            return empty(StatusCode::PAYLOAD_TOO_LARGE);
        }
        Ok(Err(_)) => return empty(StatusCode::BAD_REQUEST),
        Err(_) => return empty(StatusCode::REQUEST_TIMEOUT),
    };
    if body.len() > MAX_BODY && !protocol::restores_plugin_state(&body) {
        return empty(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let catalogs = state.catalogs.lock().expect("MCP catalog lock").clone();
    let dispatch = {
        let publications = state.publications.lock().expect("MCP publications lock");
        protocol::dispatch(
            &body,
            &state.toolsets,
            &publications,
            state.transport_allowed.load(Ordering::Acquire),
            &catalogs,
        )
    };
    let mut max_response = MAX_RESPONSE;
    let outcome = match dispatch {
        protocol::Dispatch::Notify => return empty(StatusCode::ACCEPTED),
        protocol::Dispatch::Reply(value) => value,
        protocol::Dispatch::Reference { id, request } => {
            if let Some(source) = catalogs.skills.filter(|_| request.uses_skills()) {
                let reader = source.clone();
                let request_id = id.clone();
                let result = tokio::task::spawn_blocking(move || {
                    reader.read(|library| request.reply(request_id, library))
                })
                .await;
                let current = state
                    .catalogs
                    .lock()
                    .expect("MCP catalog lock")
                    .skills
                    .as_ref()
                    .is_some_and(|now| Arc::ptr_eq(now, &source));
                match result {
                    Ok(value) if current => value,
                    _ => protocol::error(id, -32000, "Skill publication unavailable"),
                }
            } else {
                request.reply(id, &tools::skills::BUNDLED)
            }
        }
        protocol::Dispatch::LocalCatalog {
            id,
            name,
            arguments,
        } => {
            let _ = timeout(
                STANDARD_FINISH_DEADLINE,
                catalogs.wait_for_sample(name, &arguments),
            )
            .await;
            let result = catalogs.query(name, &arguments);
            let current = name == "list_ai_models"
                || state
                    .catalogs
                    .lock()
                    .expect("MCP catalog lock")
                    .samples
                    .as_ref()
                    .zip(catalogs.samples.as_ref())
                    .is_some_and(|(now, then)| Arc::ptr_eq(now, then));
            protocol::tool_response(
                id,
                if current {
                    result
                } else {
                    Err("Sample sharing changed".into())
                },
                None,
            )
        }
        protocol::Dispatch::Project(mut call) => {
            if let Some(preset) = call.factory_mosaic() {
                call.mosaic = render_mosaic(preset).await.map(Box::new);
                if call.mosaic.is_none() {
                    return empty(StatusCode::INTERNAL_SERVER_ERROR);
                }
            }
            if call.reads_plugin_state() {
                max_response = MAX_STATE_BODY;
            }
            queue_call(state, *call, observed, catalogs.host.version).await
        }
    };
    let payload = outcome.to_string();
    if payload.len() > max_response {
        return empty(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let (mime, payload) = if sse {
        (
            "text/event-stream",
            format!("event: message\ndata: {payload}\n\n"),
        )
    } else {
        ("application/json", payload)
    };
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Full::new(Bytes::from(payload)))
        .expect("valid HTTP headers")
}

/// Render a factory sound away from the project owner, one at a time, until the client leaves.
async fn render_mosaic(
    preset: &'static ndms_session::FactoryMosaicPreset,
) -> Option<ndms_session::PreparedFactoryMosaicPreset> {
    static RENDERS: Semaphore = Semaphore::const_new(1);
    let _permit = RENDERS.acquire().await.expect("open Mosaic renderer");
    let client = Arc::new(());
    let waiting = Arc::downgrade(&client);
    let prepared = tokio::task::spawn_blocking(move || {
        ndms_session::PreparedFactoryMosaicPreset::prepare(preset, || waiting.strong_count() == 0)
    })
    .await;
    drop(client);
    prepared.ok()?.ok()
}

async fn queue_call(
    state: HttpState,
    call: Call,
    observed: Option<Stamp>,
    host_version: u64,
) -> Value {
    let id = call.id.clone();
    let host = match &call.target {
        Target::Host {
            tool,
            action,
            version,
        } => Some((
            tool.name,
            *version,
            matches!(
                action,
                HostAction::Export(_)
                    | HostAction::Downloads(_)
                    | HostAction::SampleLoad(_)
                    | HostAction::Multisample(_)
                    | HostAction::MosaicImport(_)
                    | HostAction::MosaicPack(_)
                    | HostAction::FactoryKit(_)
                    | HostAction::Recorder(_)
                    | HostAction::ProjectHistory(_)
                    | HostAction::Appearance(_)
                    | HostAction::Theme(_)
                    | HostAction::Analysis(_)
                    | HostAction::SavePreset(_)
                    | HostAction::PluginEditor(_)
                    | HostAction::FilePreview(crate::FilePreviewAction::Play { .. })
                    | HostAction::RhythmAudition(_)
            ),
        )),
        _ => None,
    };
    let _permit = if host.is_some_and(|(_, _, approval)| approval) {
        let Ok(permit) = state.approvals.try_acquire() else {
            return protocol::error(
                id,
                -32000,
                "The project owner is already reviewing requests",
            );
        };
        Some(permit)
    } else {
        None
    };
    let take_stop = stops_transport(&call.target).then(|| {
        let catalogs = state.catalogs.lock().expect("MCP catalog lock");
        let host = &catalogs.host;
        ("stop", host.version, host.enabled("stop"))
    });
    let (reply, mut response) = oneshot::channel();
    let claimed = Arc::new(AtomicBool::new(false));
    let progress = Arc::<Progress>::default();
    if state
        .queue
        .try_send(Pending {
            analysis: state.analysis.clone(),
            call,
            host_version,
            observed,
            claimed: claimed.clone(),
            progress: progress.clone(),
            reply,
        })
        .is_err()
    {
        return protocol::error(id, -32000, "Project owner is busy");
    }
    if let Ok(value) = timeout(DEADLINE, &mut response).await {
        return value.unwrap_or_else(|_| protocol::error(id, -32000, "Project owner stopped"));
    }
    if claimed.swap(true, Ordering::AcqRel) {
        if let Some((tool, version, approval)) = host.or(take_stop.filter(|stop| stop.2)) {
            let host = HostWait {
                tool,
                version,
                approval,
                progress,
            };
            return wait_for_host(&state, id, response, host).await;
        }
        return timeout(STANDARD_FINISH_DEADLINE, response)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_else(|| protocol::error(id, -32000, "Project owner stopped"));
    }
    protocol::error(id, -32000, "Project owner timed out before dispatch")
}

struct HostWait {
    tool: &'static str,
    version: u64,
    approval: bool,
    progress: Arc<Progress>,
}

async fn wait_for_host(
    state: &HttpState,
    id: Value,
    mut response: oneshot::Receiver<Value>,
    HostWait {
        tool,
        version,
        mut approval,
        progress,
    }: HostWait,
) -> Value {
    let limit = if approval {
        APPROVAL_DEADLINE
    } else {
        DEADLINE
    };
    let deadline = state.analysis.deadline(limit, Duration::ZERO);
    tokio::pin!(deadline);
    let mut check = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            result = &mut response => return result.unwrap_or_else(|_| protocol::error(id,-32000,"The project owner stopped")),
            _ = &mut deadline => {
                if approval || !progress.reviewing() {
                    return protocol::error(id,-32000,"The project owner did not complete the request in time");
                }
                approval = true;
                deadline.set(state.analysis.deadline(APPROVAL_DEADLINE - DEADLINE, Duration::ZERO));
            }
            _ = check.tick() => {
                let current = *state.stamp.lock().expect("MCP stamp lock");
                let catalogs = state.catalogs.lock().expect("MCP catalog lock");
                if catalogs.host.version != version || !catalogs.host.enabled(tool) || !progress.current(current) {
                    if let Ok(value) = response.try_recv() {
                        return value;
                    }
                    return protocol::tool_response(id, Err("The request is no longer active".into()),current);
                }
            }
        }
    }
}

fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, ()> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .map(|value| value.to_str().map_err(|_| ()))
        .transpose()?;
    if values.next().is_some() {
        return Err(());
    }
    Ok(value)
}

fn empty(status: StatusCode) -> Reply {
    Response::builder()
        .status(status)
        .body(Full::default())
        .expect("valid HTTP status")
}

#[cfg(test)]
mod session_action_tests {
    use super::*;

    #[test]
    fn group_is_a_valid_slot_cancel_target_only_for_an_existing_row() {
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39, "sceneCount": 2, "tracks": [
                    {"type": 3}, {"type": 1, "groupId": 0}, {"type": 2, "returnIndex": 0}
                ]
            }))
            .unwrap();
        let session = ProjectSession::new(document);
        let group = session.track_id(0).unwrap();
        let child = session.track_id(1).unwrap();
        let return_track = session.track_id(2).unwrap();
        let valid_cancel = |track, scene| {
            valid_session_action(&session, SessionAction::CancelSlot { track, scene })
        };
        assert!(valid_cancel(group, 1));
        assert!(valid_cancel(child, 1));
        assert!(!valid_cancel(group, 2));
        assert!(!valid_cancel(return_track, 1));
        assert!(!valid_session_action(
            &session,
            SessionAction::LaunchSlot {
                track: group,
                scene: 1,
                velocity: 1.0
            }
        ));
    }
}
