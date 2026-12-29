// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Address selection adapted from Nota RemoteLinks.cs at ea4778c2.

//! Read the local interface address table without opening a Remote listener.

use std::{collections::BTreeMap, io, net::Ipv4Addr};

/// A local interface address eligible for the private Remote listener.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalAddress {
    pub address: Ipv4Addr,
    pub kind: LocalAddressKind,
}

/// In automatic selection order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LocalAddressKind {
    Usb,
    Wifi,
    Ethernet,
}

impl LocalAddressKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Wifi => "Wi-Fi",
            Self::Ethernet => "Ethernet",
        }
    }
}

/// A private IPv4 address together with the OS interface it is assigned to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalBinding {
    pub address: Ipv4Addr,
    pub interface_index: u32,
    pub kind: Option<LocalAddressKind>,
}

/// The exact active binding shown when private access was approved.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ApprovedBinding {
    pub binding: LocalBinding,
    pub automatic: bool,
}

impl ApprovedBinding {
    pub fn matches(self, snapshot: &LocalInterfaces) -> bool {
        let address = self.binding.address;
        snapshot.binding(address) == Some(self.binding)
            && (!self.automatic
                || snapshot
                    .suggestions()
                    .first()
                    .is_some_and(|link| link.address == address))
    }
}

/// One observation of active bindings, including interfaces available by manual entry.
#[derive(Default)]
pub struct LocalInterfaces {
    bindings: Vec<LocalBinding>,
    suggestions: Vec<LocalAddress>,
    names: BTreeMap<u32, String>,
}

impl LocalInterfaces {
    pub fn new(bindings: Vec<LocalBinding>) -> Self {
        let mut snapshot = Self {
            bindings,
            ..Self::default()
        };
        snapshot.suggestions = ranked(
            snapshot
                .bindings
                .iter()
                .filter_map(|link| {
                    let kind = link.kind?;
                    snapshot.binding(link.address)?;
                    Some(LocalAddress {
                        address: link.address,
                        kind,
                    })
                })
                .collect(),
        );
        snapshot
    }

    /// Add the system's names (eth0, en0, "Ethernet 2") by interface index.
    pub fn with_names(mut self, names: impl IntoIterator<Item = (u32, String)>) -> Self {
        self.names.extend(names);
        self
    }

    pub fn name(&self, interface_index: u32) -> Option<&str> {
        self.names.get(&interface_index).map(String::as_str)
    }

    pub fn suggestions(&self) -> &[LocalAddress] {
        &self.suggestions
    }

    pub fn binding(&self, address: Ipv4Addr) -> Option<LocalBinding> {
        let mut matches = self.bindings.iter().filter(|link| link.address == address);
        let first = *matches.next()?;
        // An explicit IPv4 socket cannot select between interfaces sharing that address.
        matches.all(|link| *link == first).then_some(first)
    }
}

/// List the computer's active private IPv4 endpoints in automatic selection order.
pub fn local_addresses() -> io::Result<Vec<LocalAddress>> {
    local_interfaces().map(|snapshot| snapshot.suggestions)
}

/// Read the local OS interface table without probing peers or opening a listener.
pub fn local_interfaces() -> io::Result<LocalInterfaces> {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    return system::bindings()
        .map(|(bindings, names)| LocalInterfaces::new(bindings).with_names(names));

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    Err(io::ErrorKind::Unsupported.into())
}

fn ranked(mut addresses: Vec<LocalAddress>) -> Vec<LocalAddress> {
    use std::collections::BTreeSet;

    addresses.retain(|link| link.address.is_private());
    addresses.sort_unstable_by_key(|link| (link.kind, link.address));
    let mut seen = BTreeSet::new();
    addresses.retain(|link| seen.insert(link.address));
    addresses
}

#[cfg(any(target_os = "macos", windows))]
fn has_usb_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["usb", "rndis", "apple mobile", "android"]
        .iter()
        .any(|keyword| name.contains(keyword))
}

#[cfg(target_os = "macos")]
mod macos;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod system {
    use std::{
        collections::BTreeMap,
        ffi::{CStr, c_char},
        io,
        net::Ipv4Addr,
        ptr,
    };

    #[cfg(target_os = "linux")]
    use super::LocalAddressKind;
    use super::LocalBinding;

    // Prefix common to the Linux and Darwin C ifaddrs structs.
    #[repr(C)]
    struct IfAddr {
        next: *const IfAddr,
        name: *const c_char,
        flags: u32,
        address: *const u8,
    }

    unsafe extern "C" {
        fn if_nametoindex(name: *const c_char) -> u32;
        fn getifaddrs(head: *mut *const IfAddr) -> i32;
        fn freeifaddrs(head: *const IfAddr);
    }

    struct Interfaces(*const IfAddr);

    impl Drop for Interfaces {
        fn drop(&mut self) {
            // SAFETY: This is the original non-null head of a successful C allocation.
            unsafe { freeifaddrs(self.0) };
        }
    }

    pub(super) fn contains(address: Ipv4Addr) -> io::Result<bool> {
        find(|candidate, _| candidate == address)
    }

    pub(super) fn bindings() -> io::Result<(Vec<LocalBinding>, BTreeMap<u32, String>)> {
        #[cfg(target_os = "macos")]
        let media = super::macos::media();

        let mut bindings = Vec::new();
        let mut names = BTreeMap::new();
        find(|address, interface| {
            const RUNNING: u32 = 0x40;
            if interface.flags & RUNNING != 0 && address.is_private() && !interface.name.is_null() {
                // SAFETY: ifa_name is a NUL-terminated interface name owned by the list.
                let (name, interface_index) = unsafe {
                    (
                        CStr::from_ptr(interface.name).to_string_lossy(),
                        if_nametoindex(interface.name),
                    )
                };
                #[cfg(target_os = "linux")]
                let kind = linux_kind(&name);
                #[cfg(target_os = "macos")]
                let kind = media.get(name.as_ref()).copied();
                if interface_index != 0 {
                    bindings.push(LocalBinding {
                        address,
                        interface_index,
                        kind,
                    });
                    names.insert(interface_index, name.into_owned());
                }
            }
            false
        })?;
        Ok((bindings, names))
    }

    #[cfg(target_os = "linux")]
    fn linux_kind(name: &str) -> Option<LocalAddressKind> {
        use std::{fs, path::Path};

        let path = Path::new("/sys/class/net").join(name);
        let device = path.join("device");
        if path.join("wireless").exists() || path.join("phy80211").exists() {
            return Some(LocalAddressKind::Wifi);
        }
        let ethernet = fs::read_to_string(path.join("type")).ok()?;
        if ethernet.trim() != "1" {
            return None;
        }
        if fs::read_link(device.join("subsystem"))
            .ok()
            .is_some_and(|link| link.ends_with("usb"))
        {
            Some(LocalAddressKind::Usb)
        } else if device.exists() {
            Some(LocalAddressKind::Ethernet)
        } else {
            None
        }
    }

    fn find(mut predicate: impl FnMut(Ipv4Addr, &IfAddr) -> bool) -> io::Result<bool> {
        let mut head = ptr::null();
        // SAFETY: getifaddrs receives a writable pointer to one list head.
        if unsafe { getifaddrs(&mut head) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if head.is_null() {
            return Ok(false);
        }
        let interfaces = Interfaces(head);
        let mut current = interfaces.0;
        // SAFETY: The OS list remains owned by interfaces throughout traversal.
        while let Some(interface) = unsafe { current.as_ref() } {
            const UP: u32 = 1;
            if interface.flags & UP != 0 && !interface.address.is_null() {
                // SAFETY: A non-null ifa_addr points to a sockaddr. The family
                // occupies the first two bytes on Linux and the second on Darwin.
                let family = unsafe {
                    #[cfg(target_os = "linux")]
                    {
                        u16::from_ne_bytes(interface.address.cast::<[u8; 2]>().read())
                    }
                    #[cfg(target_os = "macos")]
                    {
                        u16::from(interface.address.add(1).read())
                    }
                };
                const IPV4: u16 = 2;
                if family == IPV4 {
                    // SAFETY: AF_INET supplies a sockaddr_in. sin_addr is at byte 4.
                    let bytes = unsafe { interface.address.add(4).cast::<[u8; 4]>().read() };
                    if predicate(Ipv4Addr::from(bytes), interface) {
                        return Ok(true);
                    }
                }
            }
            current = interface.next;
        }
        Ok(false)
    }
}

#[cfg(windows)]
mod system {
    use std::{collections::BTreeMap, io, net::Ipv4Addr};

    use super::{LocalAddressKind, LocalBinding, has_usb_name};

    // MIB_IFROW, including the byte description returned by GetIfEntry.
    #[repr(C)]
    struct IfRow {
        name: [u16; 256],
        index: u32,
        kind: u32,
        mtu: u32,
        speed: u32,
        hardware_address_length: u32,
        hardware_address: [u8; 8],
        admin_status: u32,
        oper_status: u32,
        last_change: u32,
        statistics: [u32; 12],
        description_length: u32,
        description: [u8; 256],
    }

    const _: () = assert!(size_of::<IfRow>() == 860);

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetIpAddrTable(table: *mut u32, size: *mut u32, sort: i32) -> u32;
        fn GetIfEntry(row: *mut IfRow) -> u32;
        fn ConvertInterfaceIndexToLuid(index: u32, luid: *mut u64) -> u32;
        fn ConvertInterfaceLuidToAlias(luid: *const u64, alias: *mut u16, length: usize) -> u32;
    }

    pub(super) fn contains(address: Ipv4Addr) -> io::Result<bool> {
        find(|candidate, _| candidate == address)
    }

    pub(super) fn bindings() -> io::Result<(Vec<LocalBinding>, BTreeMap<u32, String>)> {
        let mut bindings = Vec::new();
        let mut names = BTreeMap::new();
        find(|address, interface_index| {
            if address.is_private()
                && let Some(row) = active_interface(interface_index)
            {
                bindings.push(LocalBinding {
                    address,
                    interface_index,
                    kind: kind(&row),
                });
                if let Some(name) = alias(interface_index) {
                    names.insert(interface_index, name);
                }
            }
            false
        })?;
        Ok((bindings, names))
    }

    /// The name Windows shows for the connection, such as "Ethernet 2".
    fn alias(index: u32) -> Option<String> {
        let mut luid = 0;
        let mut alias = [0; 257];
        // SAFETY: NET_LUID is one u64, and alias is writable for the length passed with it.
        let found = unsafe {
            ConvertInterfaceIndexToLuid(index, &mut luid) == 0
                && ConvertInterfaceLuidToAlias(&luid, alias.as_mut_ptr(), alias.len()) == 0
        };
        let end = alias.iter().position(|&unit| unit == 0)?;
        (found && end > 0).then(|| String::from_utf16_lossy(&alias[..end]))
    }

    fn active_interface(index: u32) -> Option<IfRow> {
        // SAFETY: All fields have integer representations. GetIfEntry requires only index as input.
        let mut row: IfRow = unsafe { std::mem::zeroed() };
        row.index = index;
        // SAFETY: row uses the C layout of MIB_IFROW and is writable for the whole call.
        if unsafe { GetIfEntry(&mut row) } != 0 || !matches!(row.oper_status, 4 | 5) {
            return None;
        }
        Some(row)
    }

    fn kind(row: &IfRow) -> Option<LocalAddressKind> {
        let description = row.description.get(..row.description_length as usize)?;
        let description = String::from_utf8_lossy(description).to_ascii_lowercase();
        if ["virtual", "vmware", "tunnel", "loopback"]
            .iter()
            .any(|keyword| description.contains(keyword))
        {
            return None;
        }
        match row.kind {
            71 => Some(LocalAddressKind::Wifi),
            6 if has_usb_name(&description) => Some(LocalAddressKind::Usb),
            6 => Some(LocalAddressKind::Ethernet),
            _ => None,
        }
    }

    fn find(mut predicate: impl FnMut(Ipv4Addr, u32) -> bool) -> io::Result<bool> {
        const INSUFFICIENT_BUFFER: u32 = 122;
        // MIB_IPADDRTABLE starts with a DWORD count followed by MIB_IPADDRROW
        // entries: five DWORDs and two WORDs. The address is in network order.
        const WORDS_PER_ROW: usize = 6;
        const DISCONNECTED: u16 = 0x0008;
        let mut bytes = 0;
        // SAFETY: For the sizing call the API accepts a null buffer and writable length.
        let result = unsafe { GetIpAddrTable(std::ptr::null_mut(), &mut bytes, 0) };
        if result != INSUFFICIENT_BUFFER {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        for _ in 0..3 {
            let mut table = Vec::<u32>::new();
            let words = (bytes as usize).div_ceil(size_of::<u32>());
            table.try_reserve_exact(words).map_err(io::Error::other)?;
            table.resize(words, 0);
            // SAFETY: table points to an aligned, initialized allocation of at least bytes.
            match unsafe { GetIpAddrTable(table.as_mut_ptr(), &mut bytes, 0) } {
                INSUFFICIENT_BUFFER => continue,
                0 => {
                    let (count, rows) = table.split_first().ok_or(io::ErrorKind::InvalidData)?;
                    let mut rows = rows.chunks_exact(WORDS_PER_ROW);
                    if *count as usize > rows.len() {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    return Ok(rows.by_ref().take(*count as usize).any(|row| {
                        let flags = (row[5] >> 16) as u16;
                        flags & DISCONNECTED == 0
                            && predicate(Ipv4Addr::from(row[0].to_ne_bytes()), row[1])
                    }));
                }
                error => return Err(io::Error::from_raw_os_error(error as i32)),
            }
        }
        Err(io::Error::other(
            "The local IPv4 interface table changed. Try again.",
        ))
    }
}

pub(crate) fn contains(address: std::net::Ipv4Addr) -> std::io::Result<bool> {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    return system::contains(address);

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = address;
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;

    #[test]
    fn address_table_contains_loopback_without_starting_a_listener() {
        assert!(contains(std::net::Ipv4Addr::LOCALHOST).unwrap());
        assert!(!contains(std::net::Ipv4Addr::UNSPECIFIED).unwrap());
    }

    #[test]
    fn every_listed_interface_has_the_systems_name() {
        let interfaces = local_interfaces().unwrap();
        for binding in &interfaces.bindings {
            assert!(
                interfaces
                    .name(binding.interface_index)
                    .is_some_and(|name| !name.is_empty()),
                "{binding:?}"
            );
        }
    }
}

#[cfg(test)]
#[test]
fn remote_address_suggestions_rank_active_private_links_and_deduplicate() {
    use LocalAddressKind::{Ethernet, Usb, Wifi};

    let ethernet = LocalAddress {
        address: Ipv4Addr::new(10, 6, 0, 1),
        kind: Ethernet,
    };
    let wifi = LocalAddress {
        address: Ipv4Addr::new(172, 16, 0, 2),
        kind: Wifi,
    };
    let usb = LocalAddress {
        address: Ipv4Addr::new(192, 168, 42, 1),
        kind: Usb,
    };
    assert_eq!(
        ranked(vec![
            ethernet,
            wifi,
            LocalAddress {
                kind: Ethernet,
                ..usb
            },
            LocalAddress {
                address: Ipv4Addr::new(169, 254, 0, 3),
                kind: Usb
            },
            LocalAddress {
                address: Ipv4Addr::LOCALHOST,
                kind: Wifi
            },
            LocalAddress {
                address: Ipv4Addr::new(203, 0, 113, 2),
                kind: Usb
            },
            usb,
        ]),
        [usb, wifi, ethernet],
    );
    assert_eq!(ranked(vec![ethernet, wifi]), [wifi, ethernet]);
    assert_eq!(ranked(vec![ethernet]), [ethernet]);
    assert!(ranked(vec![]).is_empty());
}
