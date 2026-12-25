// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Pairing protocol adapted from Nota RemotePairing.cs at ea4778c2.

use std::{
    io,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const LOCKOUT: Duration = Duration::from_secs(30);
const MAX_FAILURES: u8 = 5;
const MAX_DEVICES: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    PlayNotes,
    Control,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

struct Trusted {
    device: Device,
    hash: [u8; 32],
}

pub(crate) struct Pairing {
    code: Option<(String, Instant)>,
    last_code: Option<String>,
    ttl: Duration,
    failures: u8,
    lockout: Option<Instant>,
    trusted: Vec<Trusted>,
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
        }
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

    pub(crate) fn clear_grants(&mut self) {
        self.invalidate_code();
        self.failures = 0;
        self.lockout = None;
        self.trusted.clear();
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
        self.trusted.push(Trusted {
            device: device.clone(),
            hash: hash(&token),
        });
        self.failures = 0;
        self.invalidate_code();
        Ok((device, token))
    }

    pub(crate) fn authenticate(&self, token: &str) -> Option<Device> {
        if token.len() != 43 {
            return None;
        }
        let hash = hash(token);
        self.trusted
            .iter()
            .find(|trusted| bool::from(trusted.hash.ct_eq(&hash)))
            .map(|trusted| trusted.device.clone())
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
        true
    }

    pub(crate) fn rename(&mut self, id: &str, name: &str) {
        if let Some(trusted) = self
            .trusted
            .iter_mut()
            .find(|trusted| trusted.device.id == id)
        {
            trusted.device.name = clean_name(name);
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
        true
    }
}

fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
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
}
