// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Pairing protocol adapted from Nota RemotePairing.cs at ea4778c2.

use std::{
    io,
    net::Ipv4Addr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const LOCKOUT: Duration = Duration::from_secs(30);
const MAX_FAILURES: u8 = 5;
const MAX_DEVICES: usize = 32;
/// A device that has not connected for this long has to pair again.
pub const TRUST_LIFETIME: Duration = Duration::from_secs(90 * 24 * 60 * 60);
/// Reconnecting more often than this does not need another save.
const LAST_SEEN_STEP: u64 = 60 * 60;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    #[default]
    PlayNotes,
    Control,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub access: Access,
}

pub struct PairingCode {
    text: String,
    pub remaining: Duration,
}

impl PairingCode {
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl std::fmt::Debug for PairingCode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PairingCode")
            .field("remaining", &self.remaining)
            .finish_non_exhaustive()
    }
}

/// A device that paired once. The host can save this. The token itself stays on the device.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedDevice {
    pub device: Device,
    token_sha256: [u8; 32],
    /// The listener the device paired with. Its token is refused on every other address.
    pub address: Ipv4Addr,
    /// Seconds since the Unix epoch.
    pub last_seen: u64,
}

impl TrustedDevice {
    pub fn unused_for(&self) -> Duration {
        Duration::from_secs(unix_now().saturating_sub(self.last_seen))
    }

    /// Whether both entries come from the same pairing.
    pub fn same_token(&self, other: &Self) -> bool {
        self.token_sha256 == other.token_sha256
    }

    /// A time far in the future means a changed clock, so it does not extend the trust.
    fn expired(&self) -> bool {
        unix_now().abs_diff(self.last_seen) >= TRUST_LIFETIME.as_secs()
    }
}

pub(crate) struct Pairing {
    code: Option<(String, Instant)>,
    last_code: Option<String>,
    ttl: Duration,
    failures: u8,
    lockout: Option<Instant>,
    trusted: Vec<TrustedDevice>,
    address: Ipv4Addr,
    remembers: bool,
    revision: u64,
}

impl Pairing {
    pub(crate) fn new(ttl: Duration) -> Self {
        Self {
            code: None,
            last_code: None,
            ttl,
            failures: 0,
            lockout: None,
            trusted: Vec::new(),
            address: Ipv4Addr::LOCALHOST,
            remembers: false,
            revision: 0,
        }
    }

    /// Continue with devices the host saved, and keep them across listeners from now on.
    pub(crate) fn remember(&mut self, mut devices: Vec<TrustedDevice>) {
        let saved = devices.len();
        devices.retain(|trusted| !trusted.expired());
        if devices.len() != saved {
            self.revision += 1;
        }
        self.trusted = devices;
        self.remembers = true;
    }

    pub(crate) fn remembers(&self) -> bool {
        self.remembers
    }

    /// Changes whenever the host should save the devices again.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn listen(&mut self, address: Ipv4Addr) {
        self.address = address;
    }

    fn refresh(&mut self, now: Instant) -> io::Result<()> {
        if self.code.as_ref().is_some_and(|(_, end)| now < *end) {
            return Ok(());
        }
        let code = loop {
            let random = u16::from_ne_bytes(random_bytes()?);
            if random < 60_000 {
                let code = format!("{:04}", random % 10_000);
                if self.last_code.as_ref() != Some(&code) {
                    break code;
                }
            }
        };
        self.last_code = Some(code.clone());
        self.code = Some((code, now + self.ttl));
        Ok(())
    }

    pub(crate) fn code(&mut self, now: Instant) -> io::Result<PairingCode> {
        self.refresh(now)?;
        Ok(self.active_code(now).unwrap())
    }

    pub(crate) fn active_code(&self, now: Instant) -> Option<PairingCode> {
        let (text, end) = self.code.as_ref()?;
        (*end > now).then(|| PairingCode {
            text: text.clone(),
            remaining: *end - now,
        })
    }

    pub(crate) fn invalidate_code(&mut self) {
        self.code = None;
    }

    /// Cross a network boundary. A remembered device stays, tied to the address it paired with.
    pub(crate) fn clear_grants(&mut self) {
        self.invalidate_code();
        self.failures = 0;
        self.lockout = None;
        if !self.remembers {
            self.trusted.clear();
        }
    }

    pub(crate) fn pair(
        &mut self,
        code: &str,
        name: &str,
        now: Instant,
    ) -> Result<(Device, String), &'static str> {
        if self.lockout.is_some_and(|until| now < until) {
            return Err("locked");
        }
        let Some((correct, _)) = self.code.as_ref().filter(|(_, end)| *end > now) else {
            self.invalidate_code();
            return Err("code");
        };
        let correct = correct.as_bytes();
        if !bool::from(correct.ct_eq(code.as_bytes())) {
            self.failures += 1;
            if self.failures >= MAX_FAILURES {
                self.failures = 0;
                self.lockout = Some(now + LOCKOUT);
                return Err("locked");
            }
            return Err("code");
        }
        if self.trusted.len() >= MAX_DEVICES {
            return Err("busy");
        }
        let token = URL_SAFE_NO_PAD.encode(random_bytes::<32>().map_err(|_| "unavailable")?);
        let id = URL_SAFE_NO_PAD.encode(random_bytes::<12>().map_err(|_| "unavailable")?);
        let device = Device {
            id,
            name: clean_name(name),
            access: Access::PlayNotes,
        };
        self.trusted.push(TrustedDevice {
            device: device.clone(),
            token_sha256: hash(&token),
            address: self.address,
            last_seen: unix_now(),
        });
        self.revision += 1;
        self.failures = 0;
        self.invalidate_code();
        Ok((device, token))
    }

    /// A device that paired again and still has its earlier token keeps its entry and access,
    /// so scanning a code twice does not list it twice.
    pub(crate) fn supersede(&mut self, earlier: &str, device: Device) -> Device {
        let Some(index) = self.find(earlier) else {
            return device;
        };
        let known = self.trusted.swap_remove(index).device;
        for trusted in &mut self.trusted {
            if trusted.device.id == device.id {
                trusted.device = known.clone();
            }
        }
        known
    }

    fn find(&self, token: &str) -> Option<usize> {
        if token.len() != 43 {
            return None;
        }
        let hash = hash(token);
        self.trusted.iter().position(|trusted| {
            bool::from(trusted.token_sha256.ct_eq(&hash))
                && trusted.address == self.address
                && !trusted.expired()
        })
    }

    pub(crate) fn authenticate(&mut self, token: &str) -> Option<Device> {
        let index = self.find(token)?;
        let trusted = &mut self.trusted[index];
        let now = unix_now();
        if now.abs_diff(trusted.last_seen) >= LAST_SEEN_STEP {
            trusted.last_seen = now;
            self.revision += 1;
        }
        Some(trusted.device.clone())
    }

    pub(crate) fn trusted(&self) -> Vec<TrustedDevice> {
        self.trusted.clone()
    }

    pub(crate) fn device(&self, id: &str) -> Option<&Device> {
        self.trusted
            .iter()
            .find(|trusted| trusted.device.id == id)
            .map(|trusted| &trusted.device)
    }

    pub(crate) fn devices(&self) -> Vec<Device> {
        self.trusted
            .iter()
            .map(|trusted| trusted.device.clone())
            .collect()
    }

    pub(crate) fn set_access(&mut self, id: &str, access: Access) -> bool {
        let Some(trusted) = self
            .trusted
            .iter_mut()
            .find(|trusted| trusted.device.id == id)
        else {
            return false;
        };
        trusted.device.access = access;
        self.revision += 1;
        true
    }

    pub(crate) fn rename(&mut self, id: &str, name: &str) {
        if let Some(trusted) = self
            .trusted
            .iter_mut()
            .find(|trusted| trusted.device.id == id)
        {
            trusted.device.name = clean_name(name);
            self.revision += 1;
        }
    }

    pub(crate) fn revoke(&mut self, id: &str) -> bool {
        let Some(index) = self
            .trusted
            .iter()
            .position(|trusted| trusted.device.id == id)
        else {
            return false;
        };
        self.trusted.swap_remove(index);
        self.revision += 1;
        true
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

pub(crate) fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes)
}

fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token).into()
}

fn clean_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "Phone".into()
    } else {
        cleaned.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_trust_boundary_drops_pairing_and_control_grants() {
        let now = Instant::now();
        let mut pairing = Pairing::new(Duration::from_secs(120));
        let first = pairing.code(now).unwrap();
        let (device, token) = pairing
            .pair(first.as_str(), "Synthetic client", now)
            .unwrap();
        assert!(pairing.set_access(&device.id, Access::Control));
        let pending = pairing.code(now).unwrap();
        pairing.clear_grants();
        assert!(pairing.devices().is_empty());
        assert!(pairing.authenticate(&token).is_none());
        assert!(pairing.active_code(now).is_none());
        let next = pairing.code(now).unwrap();
        assert!(pending.as_str() != next.as_str());
        let (client, _) = pairing
            .pair(next.as_str(), "Synthetic client", now)
            .unwrap();
        assert_eq!(client.access, Access::PlayNotes);
    }

    #[test]
    fn pairing_codes_expire_and_tokens_can_be_revoked() {
        let now = Instant::now();
        let mut pairing = Pairing::new(Duration::from_secs(120));
        assert!(matches!(pairing.pair("test", "test", now), Err("code")));
        assert!(pairing.active_code(now).is_none());
        let old = pairing.code(now).unwrap();
        let later = now + Duration::from_secs(120);
        assert!(matches!(
            pairing.pair(old.as_str(), "test", later),
            Err("code")
        ));
        let fresh = pairing.code(later).unwrap();
        let (device, token) = pairing.pair(fresh.as_str(), "test", later).unwrap();
        assert!(matches!(
            pairing.pair(fresh.as_str(), "test", later),
            Err("code")
        ));
        assert_eq!(pairing.authenticate(&token), Some(device.clone()));
        assert!(pairing.revoke(&device.id));
        assert!(pairing.authenticate(&token).is_none());
    }

    #[test]
    fn repeated_guesses_lock_pairing_temporarily() {
        let now = Instant::now();
        let mut pairing = Pairing::new(Duration::from_secs(120));
        let valid = pairing.code(now).unwrap();
        for _ in 1..MAX_FAILURES {
            assert!(matches!(pairing.pair("invalid", "", now), Err("code")));
        }
        assert!(matches!(pairing.pair("invalid", "", now), Err("locked")));
        assert!(matches!(
            pairing.pair(valid.as_str(), "", now),
            Err("locked")
        ));
        assert!(pairing.pair(valid.as_str(), "", now + LOCKOUT).is_ok());
    }

    #[test]
    fn a_remembered_device_outlives_the_listener_but_not_its_address() {
        let now = Instant::now();
        let wifi = Ipv4Addr::new(192, 168, 1, 10);
        let mut pairing = Pairing::new(Duration::from_secs(120));
        pairing.remember(Vec::new());
        pairing.listen(wifi);
        let code = pairing.code(now).unwrap();
        let (device, token) = pairing.pair(code.as_str(), "Synthetic", now).unwrap();

        pairing.clear_grants();
        assert_eq!(pairing.authenticate(&token), Some(device.clone()));
        for address in [Ipv4Addr::LOCALHOST, Ipv4Addr::new(192, 168, 1, 11)] {
            pairing.listen(address);
            assert!(pairing.authenticate(&token).is_none());
        }

        let mut next = Pairing::new(Duration::from_secs(120));
        next.remember(pairing.trusted());
        assert!(next.authenticate(&token).is_none());
        next.listen(wifi);
        assert_eq!(next.authenticate(&token), Some(device));
    }
}
