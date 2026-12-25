// SPDX-License-Identifier: AGPL-3.0-only
// Protocol compatibility with Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::convert::Infallible;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{HeaderMap, Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use ndms_session::{ProjectSession, Stamp};
use serde_json::Value;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::time::timeout;

use crate::local_catalog::LocalCatalogs;
use crate::protocol::{self, Call, Target};
use crate::tools;
use crate::user_tool::{Publications, SharedPublications};
use crate::{
    ApprovedDeviceSource, ApprovedModelInventory, ApprovedSampleCatalog, SessionRuntimeView,
    Toolsets, TransportCommand, TransportView, UserTool, UserToolInvocation,
};

const DEADLINE: Duration = Duration::from_secs(3);
const CONNECTION_DEADLINE: Duration = Duration::from_secs(10);
const MAX_BODY: usize = 256 * 1024;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const QUEUE_CAPACITY: usize = 8;

type Reply = Response<Full<Bytes>>;

pub struct McpServer {
    addr: SocketAddr,
    toolsets: Toolsets,
    transport_allowed: Arc<AtomicBool>,
    publications: SharedPublications,
    catalogs: Arc<Mutex<LocalCatalogs>>,
    queue: mpsc::Receiver<Pending>,
    stamp: Arc<Mutex<Option<Stamp>>>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

struct Pending {
    call: Call,
    observed: Option<Stamp>,
    claimed: Arc<AtomicBool>,
    reply: oneshot::Sender<Value>,
}

#[derive(Clone)]
struct HttpState {
    addr: SocketAddr,
    publications: SharedPublications,
    catalogs: Arc<Mutex<LocalCatalogs>>,
    queue: mpsc::Sender<Pending>,
    stamp: Arc<Mutex<Option<Stamp>>>,
    toolsets: Toolsets,
    transport_allowed: Arc<AtomicBool>,
}

impl McpServer {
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
            addr,
            publications: publications.clone(),
            catalogs: catalogs.clone(),
            transport_allowed: transport_allowed.clone(),
            queue: send,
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
            stamp,
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Publish descriptors only after the project owner explicitly approved external use.
    /// The owner supplies the approved implementation separately when polling.
    pub fn publish_user_tools(&mut self, tools: Vec<UserTool>) -> io::Result<()> {
        if !tools.is_empty() && !self.toolsets.includes("scripting") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The scripting toolset is disabled",
            ));
        }
        self.publications
            .lock()
            .expect("MCP publications lock")
            .replace(tools)
    }

    /// Publish an owner-approved metadata snapshot. This never scans or opens a sample path.
    pub fn set_sample_catalog(&mut self, catalog: Option<ApprovedSampleCatalog>) -> io::Result<()> {
        if catalog.is_some() && !self.toolsets.includes("library") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The library toolset is disabled",
            ));
        }
        self.catalogs.lock().expect("MCP catalog lock").samples = catalog.map(Arc::new);
        Ok(())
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
        self.catalogs.lock().expect("MCP catalog lock").models = inventory;
        Ok(())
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

    /// Publish playback controls after the owner has installed a working transport callback.
    pub fn enable_transport_commands(&mut self, enabled: bool) {
        self.transport_allowed.store(enabled, Ordering::Release);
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
        mut transport: TransportView,
        mut playback: impl FnMut(&ProjectSession, TransportCommand) -> Result<TransportView, String>,
        mut invoke: impl FnMut(&mut ProjectSession, UserToolInvocation),
    ) -> bool {
        let before = session.stamp();
        *self.stamp.lock().expect("MCP stamp lock") = Some(before);
        for _ in 0..QUEUE_CAPACITY {
            let Ok(pending) = self.queue.try_recv() else {
                break;
            };
            if !pending.claimed.swap(true, Ordering::AcqRel) && !pending.reply.is_closed() {
                match pending.call.target {
                    Target::Builtin(_) => {
                        let published = self.catalogs.lock().expect("MCP catalog lock").clone();
                        let response = pending.call.run(
                            session,
                            &mut transport,
                            pending.observed,
                            &published,
                            |session, command| {
                                if self.transport_allowed.load(Ordering::Acquire) {
                                    playback(session, command)
                                } else {
                                    Err("Transport commands are disabled".into())
                                }
                            },
                        );
                        *self.stamp.lock().expect("MCP stamp lock") = Some(session.stamp());
                        let _ = pending.reply.send(response);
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

impl Drop for McpServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn serve(
    listener: tokio::net::TcpListener,
    state: HttpState,
    mut stopped: oneshot::Receiver<()>,
) {
    let connections = Arc::new(Semaphore::new(16));
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            connection = listener.accept() => {
                let Ok((stream, peer)) = connection else { break };
                let Ok(slot) = connections.clone().try_acquire_owned() else { continue };
                if !peer.ip().is_loopback() {
                    continue;
                }
                let state = state.clone();
                tokio::spawn(async move {
                    let _slot = slot;
                    let handler = service_fn(|request| handle(request, state.clone()));
                    let mut http = http1::Builder::new();
                    http.timer(TokioTimer::new())
                        .header_read_timeout(DEADLINE)
                        .max_buf_size(16 * 1024)
                        .keep_alive(false);
                    let _ = timeout(CONNECTION_DEADLINE, http.serve_connection(TokioIo::new(stream), handler)).await;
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
    let body = match timeout(
        DEADLINE,
        Limited::new(request.into_body(), MAX_BODY).collect(),
    )
    .await
    {
        Ok(Ok(body)) => body.to_bytes(),
        Ok(Err(error)) if error.is::<http_body_util::LengthLimitError>() => {
            return empty(StatusCode::PAYLOAD_TOO_LARGE);
        }
        Ok(Err(_)) => return empty(StatusCode::BAD_REQUEST),
        Err(_) => return empty(StatusCode::REQUEST_TIMEOUT),
    };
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
    let outcome = match dispatch {
        protocol::Dispatch::Notify => return empty(StatusCode::ACCEPTED),
        protocol::Dispatch::Reply(value) => value,
        protocol::Dispatch::Reference {
            id,
            name,
            arguments,
        } => protocol::tool_response(id, tools::reference(name, &arguments), None),
        protocol::Dispatch::LocalCatalog {
            id,
            name,
            arguments,
        } => protocol::tool_response(id, catalogs.query(name, &arguments), None),
        protocol::Dispatch::Project(call) => queue_call(state, call, observed).await,
    };
    let payload = outcome.to_string();
    if payload.len() > MAX_RESPONSE {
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

async fn queue_call(state: HttpState, call: Call, observed: Option<Stamp>) -> Value {
    let id = call.id.clone();
    let (reply, mut response) = oneshot::channel();
    let claimed = Arc::new(AtomicBool::new(false));
    if state
        .queue
        .try_send(Pending {
            call,
            observed,
            claimed: claimed.clone(),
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
        return response
            .await
            .unwrap_or_else(|_| protocol::error(id, -32000, "Project owner stopped"));
    }
    protocol::error(id, -32000, "Project owner timed out before dispatch")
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
