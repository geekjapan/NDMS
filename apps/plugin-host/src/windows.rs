// SPDX-License-Identifier: AGPL-3.0-only

use std::io;
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};

pub(crate) fn restrict_dll_search() -> io::Result<()> {
    // SAFETY: this is a dedicated worker executable and the documented flags restrict
    // implicit dependency loads to the Windows system directory.
    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
