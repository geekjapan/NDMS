// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::{BTreeMap, HashMap},
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    sync::{Arc, Mutex},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Body,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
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

use crate::{Core, MAX_CONNECTIONS, Peer, lock};

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const INPUT_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_MESSAGE: usize = 8 * 1024;

#[derive(Clone)]
struct Service {
    core: Arc<Mutex<Core>>,
    name: String,
    address: SocketAddr,
}

pub(crate) struct Running {
    pub(crate) address: SocketAddr,
    thread: JoinHandle<()>,
    shutdown: watch::Sender<bool>,
}

impl Running {
    pub(crate) fn start(port: u16, core: Arc<Mutex<Core>>, name: String) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let runtime = Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?;
        let listener = {
            let _guard = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        let state = Service {
            core,
            name,
            address,
        };
        let app = Router::new()
            .route("/ws", any(upgrade))
            .fallback(get(asset))
            .layer(middleware::from_fn_with_state(state.clone(), check_origin))
            .with_state(state);
        let (shutdown, mut exit) = watch::channel(false);
        let thread = std::thread::Builder::new()
            .name("ndms-remote".into())
            .spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        _ = exit.changed() => {}
                        _ = axum::serve(listener, app) => {}
                    }
                });
            })?;
        Ok(Self {
            address,
            thread,
            shutdown,
        })
    }

    pub(crate) fn stop(self) {
        self.shutdown.send_replace(true);
        let _ = self.thread.join();
    }
}

async fn check_origin(
    State(service): State<Service>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let expected_address = service.address.to_string();
    let localhost = format!("localhost:{}", service.address.port());
    if !matches!(host, Some(host) if host == expected_address || host == localhost) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let expected = format!("http://{}", host.unwrap());
        if origin.as_bytes() != expected.as_bytes() {
            return StatusCode::FORBIDDEN.into_response();
        }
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

async fn asset(uri: axum::http::Uri) -> Response {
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
        ("cache-control", "no-cache"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; style-src 'self' 'unsafe-inline'",
        ),
    ] {
        headers.insert(key, value.parse().unwrap());
    }
    (headers, Body::from(*bytes)).into_response()
}

async fn connect(service: Service, mut socket: WebSocket) {
    let (send, mut direct) = mpsc::channel(16);
    let (state, mut snapshot) = watch::channel(Arc::new(Vec::new()));
    let (close, mut closed) = watch::channel(None);
    let connection = {
        let mut core = lock(&service.core);
        if core.connections.len() >= MAX_CONNECTIONS {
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
                device: None,
                selection: Default::default(),
                held: BTreeMap::new(),
                pedals: Default::default(),
                gestures: HashMap::new(),
                macro_gesture: None,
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
                for packet in packets.iter() {
                    if !send_json(&mut socket, packet.clone()).await {
                        close_connection(&service, connection);
                        return;
                    }
                }
            }
            _ = tokio::time::sleep_until(last_input + INPUT_TIMEOUT) => break,
            message = socket.recv() => match message {
                Some(Ok(Message::Text(input))) => {
                    let mut core = lock(&service.core);
                    if !core.receive(connection, input.as_str(), &service.name) { break; }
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
        if peer.held.is_empty() {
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
