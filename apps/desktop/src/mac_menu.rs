// SPDX-License-Identifier: AGPL-3.0-only

//! Puts the rows of `workspace_ui::system_menu` in the macOS menu bar (MainWindow.axaml:19).

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use eframe::egui::{Context, ViewportId};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSMenu,
    NSMenuDelegate, NSMenuItem,
};
use objc2_foundation::{NSString, ns_string};

use crate::Desktop;
use crate::settings::Shortcut;
use crate::workspace_ui::system_menu::{Entry, Item, Row, key_equivalent, same_rows};

/// Rows are read again this often while the window draws.
const REFRESH_SECONDS: f64 = 0.25;

struct BarState {
    ctx: Context,
    /// The entry behind each item's tag. A rebuild starts a new generation, so an item that
    /// AppKit still holds from the last one chooses nothing.
    entries: RefCell<Vec<Entry>>,
    generation: Cell<isize>,
    chosen: RefCell<Vec<Entry>>,
    open: Cell<usize>,
}

/// How many tags one generation has.
const GENERATION: isize = 1 << 16;

define_class!(
    // SAFETY: NSObject permits subclassing and AppKit calls its delegate and targets on the main
    // thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = BarState]
    struct NdmsMenuBar;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for NdmsMenuBar {}

    // SAFETY: The methods have the signatures that NSMenuDelegate declares.
    unsafe impl NSMenuDelegate for NdmsMenuBar {
        #[unsafe(method(menuWillOpen:))]
        fn will_open(&self, _menu: &NSMenu) {
            let open = &self.ivars().open;
            open.set(open.get() + 1);
        }

        #[unsafe(method(menuDidClose:))]
        fn did_close(&self, _menu: &NSMenu) {
            let open = &self.ivars().open;
            open.set(open.get().saturating_sub(1));
            self.ivars().ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    impl NdmsMenuBar {
        /// The window handles every key itself: a text field and a focused view come before the
        /// commands. The menus only show the keys, so none of them matches here. objc2-app-kit
        /// leaves this delegate method out of its protocol.
        #[unsafe(method(menuHasKeyEquivalent:forEvent:target:action:))]
        fn has_key_equivalent(
            &self,
            _menu: *mut AnyObject,
            _event: *mut AnyObject,
            _target: *mut c_void,
            _action: *mut c_void,
        ) -> bool {
            false
        }

        #[unsafe(method(ndmsChooseMenuItem:))]
        fn choose(&self, sender: &NSMenuItem) {
            let state = self.ivars();
            let tag = sender.tag();
            if tag / GENERATION != state.generation.get() {
                return;
            }
            let entry = usize::try_from(tag % GENERATION)
                .ok()
                .and_then(|index| state.entries.borrow().get(index).cloned());
            state.chosen.borrow_mut().extend(entry);
            state.ctx.request_repaint_of(ViewportId::ROOT);
        }
    }
);

pub(crate) struct MenuBar {
    main: Retained<NSMenu>,
    application: Retained<NSMenu>,
    target: Retained<NdmsMenuBar>,
    /// The bar's own menus, and their items in the order of the rows.
    titles: Vec<Retained<NSMenuItem>>,
    items: Vec<Retained<NSMenuItem>>,
    rows: Vec<(String, Vec<Row>)>,
    about: Option<Retained<NSMenuItem>>,
    settings: [Retained<NSMenuItem>; 2],
    next: f64,
}

/// The tags of the two items in the application menu.
const ABOUT: isize = 0;
const SETTINGS: isize = 1;

impl MenuBar {
    /// Adds nothing when AppKit has no menu bar yet. The window then keeps its own menus.
    pub(crate) fn install(ctx: &Context) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let main = NSApplication::sharedApplication(mtm).mainMenu()?;
        let application = main.itemAtIndex(0)?.submenu()?;
        let allocated = NdmsMenuBar::alloc(mtm).set_ivars(BarState {
            ctx: ctx.clone(),
            entries: RefCell::default(),
            generation: Cell::new(0),
            chosen: RefCell::default(),
            open: Cell::new(0),
        });
        // SAFETY: The NSObject initializer leaves the initialized object on the main thread.
        let target: Retained<NdmsMenuBar> = unsafe { msg_send![super(allocated), init] };
        let about = (0..application.numberOfItems())
            .filter_map(|index| application.itemAtIndex(index))
            .find(|item| item.action() == Some(sel!(orderFrontStandardAboutPanel:)));
        if let Some(about) = &about {
            // SAFETY: The retained target implements the action.
            unsafe {
                about.setTarget(Some(&target));
                about.setAction(Some(sel!(ndmsChooseMenuItem:)));
            }
        }
        let settings = [NSMenuItem::separatorItem(mtm), new_item(mtm, &target)];
        // About and the update check come first (`mac_quit`).
        let first = application.numberOfItems().min(2);
        for (offset, item) in (0..).zip(&settings) {
            application.insertItem_atIndex(item, first + offset);
        }
        Some(Self {
            main,
            application,
            target,
            titles: Vec::new(),
            items: Vec::new(),
            rows: Vec::new(),
            about,
            settings,
            next: 0.0,
        })
    }

    fn take_chosen(&self) -> Vec<Entry> {
        self.target.ivars().chosen.take()
    }

    fn update(&mut self, about: &Item, settings: &Item, rows: Vec<(String, Vec<Row>)>) {
        let same = self.rows.len() == rows.len()
            && self
                .rows
                .iter()
                .zip(&rows)
                .all(|(old, new)| old.0 == new.0 && same_rows(&old.1, &new.1));
        if !same {
            // Replacing the items of an open menu would pull them from under the pointer.
            if self.target.ivars().open.get() > 0 {
                return;
            }
            self.rebuild(&rows);
        }
        self.rows = rows;
        let mut items = self.items.iter();
        for (_, rows) in &self.rows {
            show_rows(rows, &mut items);
        }
        if let Some(item) = &self.about {
            show(item, about, false);
        }
        show(&self.settings[1], settings, true);
    }

    fn rebuild(&mut self, rows: &[(String, Vec<Row>)]) {
        let mtm = self.target.mtm();
        for title in self.titles.drain(..) {
            self.main.removeItem(&title);
        }
        self.items.clear();
        let state = self.target.ivars();
        state.generation.set(state.generation.get() + 1);
        let first = state.generation.get() * GENERATION;
        let mut entries = vec![
            Entry::Command(Shortcut::About),
            Entry::Command(Shortcut::SettingsOpen),
        ];
        if let Some(about) = &self.about {
            about.setTag(first + ABOUT);
        }
        self.settings[1].setTag(first + SETTINGS);
        for (title, rows) in rows {
            let (item, menu) = submenu(mtm, title, &self.target);
            fill(
                mtm,
                &menu,
                rows,
                &self.target,
                first,
                &mut entries,
                &mut self.items,
            );
            self.main.addItem(&item);
            self.titles.push(item);
        }
        *state.entries.borrow_mut() = entries;
        // AppKit adds its search field to the last menu, Help.
        if let Some(help) = self.titles.last().and_then(|item| item.submenu()) {
            NSApplication::sharedApplication(mtm).setHelpMenu(Some(&help));
        }
    }
}

fn new_item(mtm: MainThreadMarker, target: &NdmsMenuBar) -> Retained<NSMenuItem> {
    // SAFETY: The action takes one sender, and `target` implements it and outlives the item.
    unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!(""),
            Some(sel!(ndmsChooseMenuItem:)),
            ns_string!(""),
        );
        item.setTarget(Some(target));
        item
    }
}

fn submenu(
    mtm: MainThreadMarker,
    title: &str,
    target: &NdmsMenuBar,
) -> (Retained<NSMenuItem>, Retained<NSMenu>) {
    let title = NSString::from_str(title);
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &title);
    menu.setAutoenablesItems(false);
    menu.setDelegate(Some(ProtocolObject::from_ref(target)));
    let item = NSMenuItem::new(mtm);
    item.setTitle(&title);
    item.setSubmenu(Some(&menu));
    (item, menu)
}

fn fill(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    rows: &[Row],
    target: &NdmsMenuBar,
    first: isize,
    entries: &mut Vec<Entry>,
    items: &mut Vec<Retained<NSMenuItem>>,
) {
    for row in rows {
        match row {
            Row::Line => menu.addItem(&NSMenuItem::separatorItem(mtm)),
            Row::Item(row) => {
                let item = new_item(mtm, target);
                item.setTag(first + entries.len() as isize);
                entries.push(row.entry.clone());
                menu.addItem(&item);
                items.push(item);
            }
            Row::Menu(title, rows) => {
                let (item, inner) = submenu(mtm, title, target);
                fill(mtm, &inner, rows, target, first, entries, items);
                menu.addItem(&item);
            }
        }
    }
}

fn show_rows<'a>(rows: &[Row], items: &mut impl Iterator<Item = &'a Retained<NSMenuItem>>) {
    for row in rows {
        match row {
            Row::Line => {}
            Row::Item(row) => {
                if let Some(item) = items.next() {
                    show(item, row, false);
                }
            }
            Row::Menu(_, rows) => show_rows(rows, items),
        }
    }
}

/// `fires` marks an item outside the bar's own menus. AppKit runs its key, so it has one only
/// while the item can run, and never a bare key that would swallow typing
/// (MainWindow.MenuKeys.cs:84).
fn show(item: &NSMenuItem, row: &Item, fires: bool) {
    item.setTitle(&NSString::from_str(&row.title));
    item.setEnabled(row.enabled);
    item.setState(if row.checked {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    let key = row
        .key
        .filter(|key| !fires || row.enabled && (key.modifiers.command || key.modifiers.mac_cmd))
        .and_then(key_equivalent);
    let (key, modifiers) = key.unwrap_or_default();
    let mut mask = NSEventModifierFlags::empty();
    for (held, flag) in [
        (
            modifiers.command || modifiers.mac_cmd,
            NSEventModifierFlags::Command,
        ),
        (modifiers.ctrl, NSEventModifierFlags::Control),
        (modifiers.alt, NSEventModifierFlags::Option),
        (modifiers.shift, NSEventModifierFlags::Shift),
    ] {
        mask.set(flag, held);
    }
    item.setKeyEquivalent(&NSString::from_str(&key));
    item.setKeyEquivalentModifierMask(mask);
}

impl Drop for MenuBar {
    fn drop(&mut self) {
        for title in &self.titles {
            self.main.removeItem(title);
        }
        for item in &self.settings {
            self.application.removeItem(item);
        }
        if let Some(about) = &self.about {
            // SAFETY: Give the item back AppKit's own action before the target goes.
            unsafe {
                about.setTarget(None);
                about.setAction(Some(sel!(orderFrontStandardAboutPanel:)));
            }
        }
    }
}

impl Desktop {
    /// Runs what was chosen in the menu bar and shows the current state there.
    pub(crate) fn update_menu_bar(&mut self, ctx: &Context) {
        let Some(mut bar) = self.mac_menu.take() else {
            return;
        };
        let chosen = bar.take_chosen();
        if !chosen.is_empty() {
            bar.next = 0.0;
        }
        for entry in chosen {
            self.run_system_entry(entry, ctx);
        }
        let now = ctx.input(|input| input.time);
        if now >= bar.next {
            bar.next = now + REFRESH_SECONDS;
            self.recent.poll(ctx);
            let about = self.system_command(Shortcut::About, ctx);
            let settings = self.system_command(Shortcut::SettingsOpen, ctx);
            bar.update(&about, &settings, self.system_menus(ctx));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(bar.next - now));
        }
        self.mac_menu = Some(bar);
    }
}
