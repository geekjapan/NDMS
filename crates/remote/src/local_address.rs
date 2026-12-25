// SPDX-License-Identifier: AGPL-3.0-only

//! Read the local interface address table without opening a Remote listener.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod system {
    use std::{ffi::c_char, io, net::Ipv4Addr, ptr};

    // Prefix common to the Linux and Darwin C ifaddrs structs.
    #[repr(C)]
    struct IfAddr {
        next: *const IfAddr,
        name: *const c_char,
        flags: u32,
        address: *const u8,
    }

    unsafe extern "C" {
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
                    if bytes == address.octets() {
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
    use std::{io, net::Ipv4Addr};

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetIpAddrTable(table: *mut u32, size: *mut u32, sort: i32) -> u32;
    }

    pub(super) fn contains(address: Ipv4Addr) -> io::Result<bool> {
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
                        flags & DISCONNECTED == 0 && row[0].to_ne_bytes() == address.octets()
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
}
