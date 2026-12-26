// SPDX-License-Identifier: AGPL-3.0-only

use std::{cell::Cell, ptr::null_mut};

use windows_sys::{
    Win32::{Foundation::HWND, UI::WindowsAndMessaging::*},
    core::w,
};

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(null_mut()) };
}

pub(super) fn open() -> bool {
    WINDOW.with(|window| {
        let marker = w!("NDMS.PluginHost.TestWindow");
        let previous = window.get();
        // The caller's UI loop closes the built-in STATIC window. HWNDs may be reused.
        unsafe {
            if !previous.is_null() && GetPropW(previous, marker) == previous {
                ShowWindow(previous, SW_RESTORE);
                SetForegroundWindow(previous);
                return true;
            }
            let handle = CreateWindowExW(
                0,
                w!("STATIC"),
                w!("NDMS Plugin Host Test"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                380,
                140,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if handle.is_null() {
                return false;
            }
            if SetPropW(handle, marker, handle) == 0 {
                DestroyWindow(handle);
                return false;
            }
            window.set(handle);
            ShowWindow(handle, SW_SHOW);
            true
        }
    })
}

#[test]
#[ignore = "requires an isolated Windows desktop"]
fn portable_diagnostic_window_reopens_after_native_close() {
    use crate::plugin_editor::nota_pluginhost_open_test_window as open;
    use crate::plugin_host::nota_pluginhost_pump as pump;
    assert_eq!(
        std::env::var("NDMS_TEST_PRIVATE_DESKTOP").as_deref(),
        Ok("1")
    );
    for _ in 0..2 {
        assert_eq!(open(), crate::NotaResult::Ok);
        let handle = WINDOW.get();
        assert_eq!(open(), crate::NotaResult::Ok);
        assert_eq!(WINDOW.get(), handle);
        assert_eq!(pump(), 0);
        unsafe {
            assert_ne!(IsWindowVisible(handle), 0);
            SendMessageW(handle, WM_CLOSE, 0, 0);
            assert_eq!(IsWindow(handle), 0);
        }
    }
}
