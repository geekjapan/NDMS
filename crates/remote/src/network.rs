// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::{BTreeMap, HashMap},
    future::IntoFuture,
    io,
    net::{SocketAddr, TcpListener},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Body,
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use serde_json::{Value, json};
use tokio::{
    runtime::Builder,
    sync::{mpsc, watch},
    time::{Instant as AsyncInstant, timeout},
};

use crate::{
    ApprovedBinding, Core, MAX_CONNECTIONS, Peer, listener_policy::ListenerPolicy,
    local_interfaces, lock,
};

mod address_watch;
use address_watch::AddressWatch;

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const INPUT_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_MESSAGE: usize = 8 * 1024;

#[derive(Clone)]
struct Service {
    core: Arc<Mutex<Core>>,
    name: String,
    via: &'static str,
    address: SocketAddr,
    policy: ListenerPolicy,
    shutdown: watch::Receiver<bool>,
    address_watch: Option<address_watch::LeaseReader>,
}

impl Service {
    fn authorized(&self) -> bool {
        !*self.shutdown.borrow()
            && self
                .address_watch
                .as_ref()
                .is_none_or(|lease| lease.valid())
    }
}

pub(crate) struct Running {
    pub(crate) address: SocketAddr,
    pub(crate) private: bool,
    thread: JoinHandle<()>,
    shutdown: watch::Sender<bool>,
    network_interrupted: Arc<AtomicBool>,
}

impl Running {
    pub(crate) fn start(
        policy: ListenerPolicy,
        port: u16,
        core: Arc<Mutex<Core>>,
        name: String,
        approved: Option<ApprovedBinding>,
    ) -> io::Result<Self> {
        let bind_ip = policy.bind_address()?;
        let (address_watch, kind) = if policy.is_private() {
            let approved = match approved {
                Some(approved) if approved.binding.address == bind_ip => approved,
                Some(_) => return Err(io::ErrorKind::InvalidInput.into()),
                None => ApprovedBinding {
                    binding: local_interfaces()?
                        .binding(bind_ip)
                        .ok_or(io::ErrorKind::AddrNotAvailable)?,
                    automatic: false,
                },
            };
            (Some(AddressWatch::start(approved)?), approved.binding.kind)
        } else {
            (None, None)
        };
        let listener = TcpListener::bind((bind_ip, port))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let private = policy.is_private();
        let runtime = Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?;
        let listener = {
            let _guard = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        let (shutdown, exit) = watch::channel(false);
        let state = Service {
            core: Arc::clone(&core),
            name,
            via: crate::host::link_badge(kind),
            address,
            policy,
            shutdown: exit.clone(),
            address_watch: address_watch.as_ref().map(AddressWatch::reader),
        };
        let app = Router::new()
            .route("/ws", any(upgrade))
            .fallback(get(asset))
            .layer(middleware::from_fn_with_state(state.clone(), check_request))
            .with_state(state);
        let network_interrupted = Arc::new(AtomicBool::new(false));
        let interrupted = Arc::clone(&network_interrupted);
        let revoke = shutdown.clone();
        let thread = std::thread::Builder::new()
            .name("ndms-remote".into())
            .spawn(move || {
                runtime.block_on(run_listener(
                    axum::serve(
                        listener,
                        app.into_make_service_with_connect_info::<SocketAddr>(),
                    ),
                    exit,
                    address_watch,
                    revoke,
                    &core,
                    &interrupted,
                ));
            })?;
        Ok(Self {
            address,
            private,
            thread,
            shutdown,
            network_interrupted,
        })
    }

    pub(crate) fn network_interrupted(&self) -> bool {
        self.network_interrupted.load(Ordering::Acquire)
    }

    pub(crate) fn request_stop(self) -> JoinHandle<()> {
        self.shutdown.send_replace(true);
        self.thread
    }
}

async fn run_listener(
    serve: impl IntoFuture,
    mut exit: watch::Receiver<bool>,
    address_watch: Option<AddressWatch>,
    revoke: watch::Sender<bool>,
    core: &Mutex<Core>,
    interrupted: &AtomicBool,
) {
    let lost = tokio::select! {
        biased;
        _ = exit.changed() => false,
        _ = address_watch::expired(address_watch.as_ref()) => true,
        _ = serve => false,
    };
    drop(address_watch);
    if lost {
        revoke.send_replace(true);
        lock(core).close_listener(true);
        interrupted.store(true, Ordering::Release);
    }
}

async fn check_request(
    State(service): State<Service>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if !service.authorized()
        || request.uri().authority().is_some()
        || !service.policy.allows_request(
            service.address,
            peer.ip(),
            request.uri().path() == "/ws",
            request.headers(),
        )
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

async fn upgrade(State(service): State<Service>, ws: WebSocketUpgrade) -> Response {
    if lock(&service.core).connections.len() >= MAX_CONNECTIONS {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    ws.max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .max_write_buffer_size(256 * 1024)
        .on_upgrade(move |socket| connect(service, socket))
}

async fn asset(uri: axum::http::Uri, request: HeaderMap) -> Response {
    let path = match uri.path() {
        "/" => "/index.html",
        path => path,
    };
    let Some((_, bytes)) = ASSETS.iter().find(|(route, _)| *route == path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let content_type = match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "woff2" => "font/woff2",
        "png" => "image/png",
        "mp4" => "video/mp4",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    };
    let mut headers = HeaderMap::new();
    for (key, value) in [
        ("content-type", content_type),
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; style-src 'self' 'unsafe-inline'",
        ),
    ] {
        headers.insert(key, value.parse().unwrap());
    }
    if content_type == "video/mp4" {
        headers.insert("accept-ranges", "bytes".parse().unwrap());
        if let Some(range) = request.get("range").and_then(|v| v.to_str().ok())
            && let Some((start, end)) = video_range(range, bytes.len())
        {
            headers.insert(
                "content-range",
                format!("bytes {start}-{end}/{}", bytes.len())
                    .parse()
                    .unwrap(),
            );
            return (
                StatusCode::PARTIAL_CONTENT,
                headers,
                Body::from(&bytes[start..=end]),
            )
                .into_response();
        }
    }
    (headers, Body::from(*bytes)).into_response()
}

fn video_range(range: &str, len: usize) -> Option<(usize, usize)> {
    let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
    let last = len.checked_sub(1)?;
    let (start, end) = match (start, end) {
        ("", suffix) => (len.saturating_sub(suffix.parse().ok()?), last),
        (start, "") => (start.parse().ok()?, last),
        (start, end) => (start.parse().ok()?, last.min(end.parse().ok()?)),
    };
    (start <= end).then_some((start, end))
}

async fn connect(service: Service, mut socket: WebSocket) {
    let (send, mut direct) = mpsc::channel(16);
    let (state, mut snapshot) = watch::channel(Arc::new(crate::snapshot::Wire::default()));
    let (close, mut closed) = watch::channel(None);
    let mut sent = snapshot.borrow().clone();
    let mut sent_led = None;
    let mut macro_seq = 0;
    let connection = {
        let mut core = lock(&service.core);
        if !service.authorized() || core.connections.len() >= MAX_CONNECTIONS {
            return;
        }
        let id = core.next_connection;
        let Some(next) = id.checked_add(1) else {
            return;
        };
        core.next_connection = next;
        core.connections.insert(
            id,
            Peer {
                via: service.via,
                rtt: None,
                device: None,
                selection: Default::default(),
                held: BTreeMap::new(),
                pedals: Default::default(),
                gestures: HashMap::new(),
                macro_gesture: None,
                control_cursor: Default::default(),
                followed_focus: None,
                control_gesture: None,
                articulations: Default::default(),
                direct: send,
                snapshot: state,
                closed: close,
                rate: (Instant::now(), 0),
            },
        );
        id
    };
    let mut last_input = AsyncInstant::now();
    loop {
        tokio::select! {
            biased;
            _ = closed.changed() => {
                let why = *closed.borrow();
                match why {
                    Some("forgotten") => { send_json(&mut socket, json!({"t":"denied","why":"forgotten"})).await; }
                    Some("replaced") => { send_json(&mut socket, json!({"t":"denied","why":"replaced"})).await; }
                    Some("kicked") => { send_json(&mut socket, json!({"t":"kicked"})).await; }
                    _ => {}
                }
                break;
            }
            packet = direct.recv() => {
                let Some(packet) = packet else { break };
                if !send_json(&mut socket, packet).await { break; }
            }
            update = snapshot.changed() => {
                if update.is_err() { break; }
                let packets = snapshot.borrow_and_update().clone();
                for packet in packets.changed_packets(&sent) {
                    if !send_json(&mut socket, packet.clone()).await {
                        close_connection(&service, connection);
                        return;
                    }
                }
                if packets.macro_frame != sent.macro_frame {
                    let led = packets.macro_frame.as_ref().map(|frame| frame.packet(0));
                    if led != sent_led {
                        if let Some(mut packet) = led.clone() {
                            packet["seq"] = json!(macro_seq);
                            if !send_json(&mut socket, packet).await {
                                close_connection(&service, connection);
                                return;
                            }
                            macro_seq += 1;
                        }
                        sent_led = led;
                    }
                }
                if packets.clips != sent.clips && let Some(clips) = &packets.clips {
                    for packet in crate::previews::changes(clips, sent.clips.as_ref()) {
                        if closed.borrow().is_some() {
                            break;
                        }
                        if !send_json(&mut socket, packet).await {
                            close_connection(&service, connection);
                            return;
                        }
                    }
                }
                sent = packets;
            }
            _ = tokio::time::sleep_until(last_input + INPUT_TIMEOUT) => break,
            message = socket.recv() => match message {
                Some(Ok(Message::Text(input))) => {
                    let mut core = lock(&service.core);
                    if !service.authorized() || !core.receive(connection, input.as_str(), &service.name) { break; }
                    if core.connections.get(&connection).is_some_and(|peer| peer.device.is_some()) {
                        last_input = AsyncInstant::now();
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => break,
            },
        }
    }
    close_connection(&service, connection);
    let _ = timeout(WRITE_TIMEOUT, socket.send(Message::Close(None))).await;
}

fn close_connection(service: &Service, connection: u64) {
    let mut core = lock(&service.core);
    if let Some(peer) = core.connections.get(&connection) {
        peer.close("bye");
        if peer.held.is_empty()
            && peer.pedals.is_empty()
            && peer.gestures.is_empty()
            && peer.control_gesture.is_none()
            && !core.queue.iter().any(|item| item.connection == connection)
        {
            core.connections.remove(&connection);
        }
    }
}

async fn send_json(socket: &mut WebSocket, packet: Value) -> bool {
    matches!(
        timeout(
            WRITE_TIMEOUT,
            socket.send(Message::Text(packet.to_string().into()))
        )
        .await,
        Ok(Ok(()))
    )
}
