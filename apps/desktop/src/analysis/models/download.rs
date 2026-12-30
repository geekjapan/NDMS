// SPDX-License-Identifier: AGPL-3.0-only
// Distribution locations follow Nota ModelCatalog.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{io::Read, time::Duration};

use ndms_analysis::{Pin, runtime_pin};
use ndms_network::Network;
use ureq::http::Uri;

#[cfg(test)]
mod tests;

const RELEASE: &str = "https://github.com/nota-daw/nota-models/releases/download";
const E5: &str = "https://huggingface.co/Xenova/multilingual-e5-small/resolve/761b726dd34fb83930e26aab4e9ac3899aa1fa78";
const PITCH: &str = "https://raw.githubusercontent.com/spotify/basic-pitch/v0.4.0/basic_pitch/saved_models/icassp_2022/nmp.onnx";

fn runtime_suffix(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("macos", "aarch64") => "osx-arm64.dylib",
        ("macos", "x86_64") => "osx-x86_64.dylib",
        ("windows", "aarch64") => "win-arm64.dll",
        ("windows", "x86_64") => "win-x64.dll",
        ("linux", "aarch64") => "linux-aarch64.so",
        ("linux", "x86_64") => "linux-x64.so",
        _ => return None,
    })
}

pub(super) fn location(pin: Pin<'_>) -> Option<String> {
    match pin.name {
        "nmp.onnx" => return Some(PITCH.to_owned()),
        "htdemucs.onnx" => return Some(format!("{RELEASE}/htdemucs-v1/htdemucs.onnx")),
        "model_quantized.onnx" => return Some(format!("{E5}/onnx/model_quantized.onnx")),
        "tokenizer.json" => return Some(format!("{E5}/tokenizer.json")),
        _ => {}
    }
    let runtime = runtime_pin()?;
    let suffix = match pin.name {
        "license.txt" => "LICENSE.txt",
        "third-party-notices.txt" => "ThirdPartyNotices.txt",
        name if name == runtime.library.name => {
            runtime_suffix(std::env::consts::OS, std::env::consts::ARCH)?
        }
        _ => return None,
    };
    let version = runtime.version;
    Some(format!(
        "{RELEASE}/onnxruntime-{version}/onnxruntime-{version}-{suffix}"
    ))
}

fn redirect(from: &str, value: &str) -> Option<String> {
    if value.contains(['#', '\\']) || value.starts_with("//") {
        return None;
    }
    let from: Uri = from.parse().ok()?;
    let url = if value.starts_with('/') {
        format!("https://{}{value}", from.authority()?)
    } else {
        value.to_owned()
    };
    let to: Uri = url.parse().ok()?;
    if to.scheme_str()? != "https" {
        return None;
    }
    let destination = to.authority()?.as_str();
    let allowed = match from.authority()?.as_str() {
        "github.com" => destination == "release-assets.githubusercontent.com",
        "huggingface.co" => matches!(
            destination,
            "huggingface.co"
                | "cdn-lfs.huggingface.co"
                | "cdn-lfs.hf.co"
                | "cas-bridge.xethub.hf.co"
                | "us.aws.cdn.hf.co"
        ),
        _ => false,
    };
    allowed.then_some(url)
}

pub(super) fn open(url: &str) -> Result<Box<dyn Read>, String> {
    open_through(&Network::default(), url)
}

fn open_through(network: &Network, url: &str) -> Result<Box<dyn Read>, String> {
    let mut next = url.to_owned();
    for _ in 0..5 {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_body(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(600)));
        let response = network
            .agent(&next, config)
            .get(&next)
            .header("User-Agent", "NDMS-models")
            .call()
            .map_err(|_| "Could not contact the model provider.")?;
        match response.status().as_u16() {
            200 => return Ok(Box::new(response.into_body().into_reader())),
            301 | 302 | 303 | 307 | 308 => {
                next = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| redirect(&next, value))
                    .ok_or("Unexpected redirect from the model provider.")?;
            }
            status => return Err(format!("The model provider returned HTTP {status}.")),
        }
    }
    Err("Too many redirects from the model provider.".into())
}
