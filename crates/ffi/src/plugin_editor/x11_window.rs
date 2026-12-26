// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::RefCell;

use x11rb::{
    COPY_DEPTH_FROM_PARENT,
    connection::Connection,
    protocol::{Event, xproto::*},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

thread_local! {
    static WINDOW: RefCell<Option<WindowState>> = const { RefCell::new(None) };
}

struct WindowState {
    display: RustConnection,
    window: Window,
    protocols: Atom,
    delete: Atom,
}

impl WindowState {
    fn create() -> Result<Self, Box<dyn std::error::Error>> {
        let (display, screen) = x11rb::connect(None)?;
        let screen = &display.setup().roots[screen];
        let window = display.generate_id()?;
        let protocols = display.intern_atom(false, b"WM_PROTOCOLS")?.reply()?.atom;
        let delete = display
            .intern_atom(false, b"WM_DELETE_WINDOW")?
            .reply()?
            .atom;
        let attributes = CreateWindowAux::new()
            .background_pixel(screen.white_pixel)
            .event_mask(EventMask::STRUCTURE_NOTIFY);
        display
            .create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                screen.root,
                0,
                0,
                380,
                140,
                0,
                WindowClass::INPUT_OUTPUT,
                screen.root_visual,
                &attributes,
            )?
            .check()?;
        display
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                b"NDMS Plugin Host Test",
            )?
            .check()?;
        display
            .change_property32(
                PropMode::REPLACE,
                window,
                protocols,
                AtomEnum::ATOM,
                &[delete],
            )?
            .check()?;
        Ok(Self {
            display,
            window,
            protocols,
            delete,
        })
    }

    fn show(&self) -> Result<(), Box<dyn std::error::Error>> {
        self.display.map_window(self.window)?.check()?;
        self.display
            .configure_window(
                self.window,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?
            .check()?;
        Ok(())
    }
}

pub(super) fn open() -> bool {
    pump();
    WINDOW.with_borrow_mut(|state| {
        if state.as_ref().is_some_and(|window| window.show().is_ok()) {
            return true;
        }
        *state = WindowState::create()
            .ok()
            .filter(|window| window.show().is_ok());
        state.is_some()
    })
}

pub(crate) fn pump() -> i32 {
    WINDOW.with_borrow_mut(|state| {
        let Some(current) = state.as_ref() else {
            return 0;
        };
        let mut dispatched = false;
        for _ in 0..64 {
            let close = match current.display.poll_for_event() {
                Ok(None) => break,
                Err(_) | Ok(Some(Event::DestroyNotify(_))) => true,
                Ok(Some(Event::ClientMessage(event))) => {
                    event.window == current.window
                        && event.type_ == current.protocols
                        && event.format == 32
                        && event.data.as_data32()[0] == current.delete
                }
                Ok(Some(_)) => false,
            };
            dispatched = true;
            if close {
                *state = None;
                break;
            }
        }
        i32::from(dispatched)
    })
}

#[test]
#[ignore = "requires a private X11 display"]
fn portable_diagnostic_window_reopens_after_native_close() {
    use crate::plugin_editor::nota_pluginhost_open_test_window as open;
    use crate::plugin_host::nota_pluginhost_pump as pump;
    use x11rb::protocol::xproto::ClientMessageEvent;
    assert_eq!(std::env::var("NDMS_TEST_XVFB").as_deref(), Ok("1"));
    assert_eq!(pump(), 0);
    for _ in 0..2 {
        assert_eq!(open(), crate::NotaResult::Ok);
        let id = WINDOW.with_borrow(|w| w.as_ref().unwrap().window);
        assert_eq!(open(), crate::NotaResult::Ok);
        WINDOW.with_borrow(|w| {
            let w = w.as_ref().unwrap();
            assert_eq!(id, w.window);
            let close = ClientMessageEvent::new(32, id, w.protocols, [w.delete, 0, 0, 0, 0]);
            w.display
                .send_event(false, id, EventMask::NO_EVENT, close)
                .unwrap()
                .check()
                .unwrap();
        });
        assert_eq!(std::thread::spawn(|| pump()).join().unwrap(), 0);
        assert_eq!(pump(), 1);
        assert!(WINDOW.with_borrow(Option::is_none));
        assert_eq!(pump(), 0);
    }
}
