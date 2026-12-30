// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Account, Error, JobContext, Token};
use ndms_assistant::{ModelAddress, ModelProtocol, Network};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        mpsc::{Receiver, RecvTimeoutError, TryRecvError},
    },
    time::{Duration, Instant},
};
use ureq::{
    Agent, Body,
    http::{HeaderValue, Method, Request, Response, Uri, header::AUTHORIZATION},
};

pub(super) const DEVICE_PAGE: &str = "https://github.com/login/device";

/// The OAuth app's client ID: the one NDMS was started with, or the one it was built with
/// (GitHubThemeRegistry.Connection.cs:19). An unusable value counts as none.
pub(super) fn client_id(start: Option<&str>, build: Option<&str>) -> Option<String> {
    [start, build]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|id| valid_code(id))
        .map(str::to_owned)
}

pub(super) trait Http: Send + Sync {
    fn send(&self, request: Request<Vec<u8>>) -> Result<Response<Body>, Error>;

    fn wait(&self, stop: &Receiver<()>, seconds: u64) -> Result<(), Error> {
        match stop.recv_timeout(Duration::from_secs(seconds)) {
            Err(RecvTimeoutError::Timeout) => Ok(()),
            _ => Err(Error::Cancelled),
        }
    }
}

/// The way to GitHub, through the system's proxy if there is one. Each host has its own agent,
/// because `no_proxy` may name only one of them.
#[derive(Default)]
pub(super) struct Web {
    network: Network,
    agents: Mutex<HashMap<String, Agent>>,
}

impl Web {
    #[cfg(test)]
    pub(super) fn new(network: Network) -> Self {
        Self {
            network,
            ..Self::default()
        }
    }

    /// Reads the system's certificates the first time, so call it off the UI thread.
    pub(super) fn agent(&self, uri: &Uri) -> Result<Agent, Error> {
        let host = uri.host().ok_or(Error::Failed)?;
        let mut agents = self.agents.lock().map_err(|_| Error::Failed)?;
        if let Some(agent) = agents.get(host) {
            return Ok(agent.clone());
        }
        let address = ModelAddress::parse(&format!("https://{host}"), ModelProtocol::OpenAi)
            .map_err(|_| Error::Failed)?;
        let config = self.network.config(&address);
        let agent = config
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(25)))
            .build()
            .new_agent();
        agents.insert(host.to_owned(), agent.clone());
        Ok(agent)
    }
}

impl Http for Web {
    fn send(&self, request: Request<Vec<u8>>) -> Result<Response<Body>, Error> {
        let agent = self.agent(request.uri())?;
        let response = if request.method() == Method::GET {
            agent.run(request.map(|_| ()))
        } else {
            agent.run(request)
        };
        // The reason may name the proxy, so it goes no further.
        response.map_err(|_| Error::Failed)
    }
}

pub(super) fn valid_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl JobContext {
    fn request(&self, request: Request<Vec<u8>>) -> Result<Value, Error> {
        self.check_cancel()?;
        let mut response = self.http.send(request)?;
        self.check_cancel()?;
        if !response.status().is_success() {
            return Err(Error::Status(response.status().as_u16()));
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(4 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| Error::Failed)?;
        serde_json::from_slice(&bytes).map_err(|_| Error::Failed)
    }

    fn check_cancel(&self) -> Result<(), Error> {
        if matches!(self.stop.try_recv(), Err(TryRecvError::Empty)) {
            Ok(())
        } else {
            Err(Error::Cancelled)
        }
    }

    pub(super) fn api(
        &self,
        token: &Token,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, Error> {
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {}", token.0)).map_err(|_| Error::Failed)?;
        auth.set_sensitive(true);
        let mut request = Request::builder()
            .method(method)
            .uri(format!("https://api.github.com/{path}"))
            .header("User-Agent", "NDMS-Theme-Registry")
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header(AUTHORIZATION, auth);
        let bytes = if let Some(body) = body {
            request = request.header("Content-Type", "application/json");
            serde_json::to_vec(&body).map_err(|_| Error::Failed)?
        } else {
            Vec::new()
        };
        self.request(request.body(bytes).map_err(|_| Error::Failed)?)
    }

    fn oauth(&self, path: &str, form: String) -> Result<Value, Error> {
        self.request(
            Request::post(format!("https://github.com/login/{path}"))
                .header("User-Agent", "NDMS-Theme-Registry")
                .header("Accept", "application/json")
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form.into_bytes())
                .map_err(|_| Error::Failed)?,
        )
    }

    pub(super) fn identify(&self, token: Token) -> Result<Account, Error> {
        let user = self.api(&token, Method::GET, "user", None)?;
        let login = user["login"]
            .as_str()
            .filter(|s| valid_code(s))
            .ok_or(Error::Failed)?;
        Ok(Account {
            login: login.to_owned(),
            token,
        })
    }

    pub(super) fn authorize(&self, id: &str) -> Result<Account, Error> {
        let challenge = self.oauth("device/code", format!("client_id={id}&scope=public_repo"))?;
        let device = challenge["device_code"]
            .as_str()
            .filter(|s| valid_code(s))
            .ok_or(Error::Failed)?;
        let code = challenge["user_code"]
            .as_str()
            .filter(|s| valid_code(s))
            .ok_or(Error::Failed)?;
        let expires = challenge["expires_in"]
            .as_u64()
            .filter(|n| *n <= 3600)
            .ok_or(Error::Failed)?;
        let deadline = Instant::now() + Duration::from_secs(expires);
        let mut interval = challenge["interval"]
            .as_u64()
            .ok_or(Error::Failed)?
            .clamp(1, 3600);
        self.code(code.to_owned())?;
        loop {
            if Instant::now() + Duration::from_secs(interval) >= deadline {
                return Err(Error::Incomplete);
            }
            self.http.wait(&self.stop, interval)?;
            if Instant::now() >= deadline {
                return Err(Error::Incomplete);
            }
            let response = self.oauth("oauth/access_token", format!(
                "client_id={id}&device_code={device}&grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"
            ))?;
            if let Some(value) = response["access_token"].as_str() {
                if response["scope"] != "public_repo" {
                    return Err(Error::Failed);
                }
                let account = self.identify(Token::parse(value.to_owned())?)?;
                if Instant::now() >= deadline {
                    return Err(Error::Incomplete);
                }
                return Ok(account);
            }
            match response["error"].as_str() {
                Some("authorization_pending") => {}
                Some("slow_down") => interval += 5,
                Some("access_denied" | "expired_token") => return Err(Error::Incomplete),
                _ => return Err(Error::Failed),
            }
        }
    }
}
