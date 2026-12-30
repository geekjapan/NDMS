// SPDX-License-Identifier: AGPL-3.0-only

//! The connection saved in an earlier run comes back when Connections opens and when a theme is
//! chosen for submission (PreferencesWindow.Connections.cs:118,130).

use super::*;

const CHECKING: &str = "Checking the saved connection…";
const RETRY: &str = "Restore saved connection";
const FAILED: &str = "GitHub request failed. Try again.";
const NONE: &str = "No saved connection was found.";

fn saved() -> (Arc<Memory>, Screen) {
    let vault = Arc::new(Memory::default());
    vault.stored.store(true, SeqCst);
    let screen = Screen::new(Some(vault.clone()));
    (vault, screen)
}

impl Memory {
    fn read(&self) -> usize {
        self.reads.load(SeqCst)
    }

    /// Reading happens on a thread of its own.
    fn wait_for_read(&self, times: usize) {
        let end = Instant::now() + Duration::from_secs(3);
        while self.read() < times {
            assert!(Instant::now() < end, "read {} times", self.read());
            std::thread::yield_now();
        }
    }
}

#[test]
fn f2082_opening_connections_restores_the_saved_account_once_a_run() {
    let (vault, mut screen) = saved();
    screen.draw(vec![]);
    assert_eq!(vault.read(), 0);
    screen.server.reply(200, json!({"login":"mock-user"}));
    screen.click("Connections");
    screen.until("GitHub · @mock-user");
    assert!(screen.shows("Saved in the system password store."));
    {
        let calls = screen.server.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].uri(), "https://api.github.com/user");
        assert!(calls[0].headers()["authorization"].is_sensitive());
    }
    screen.revisit();
    assert!(screen.shows("GitHub · @mock-user"));
    screen.click("Cancel");
    screen.settings.open();
    screen.until("GitHub · @mock-user");
    assert_eq!((vault.read(), screen.server.count()), (1, 1));
    assert_eq!(vault.writes.load(SeqCst), 0);
}

#[test]
fn f2082_the_check_is_shown_and_can_be_cancelled_before_anything_is_sent() {
    let (vault, mut screen) = saved();
    vault.hold.store(true, SeqCst);
    screen.click("Connections");
    screen.until(CHECKING);
    assert!(!screen.shows("Connect to GitHub"));
    vault.wait_for_read(1);
    screen.click("Cancel connection");
    screen.until("Connect to GitHub");
    assert!(screen.shows(RETRY));
    // Leaving the page cancels as well, and the next visit checks again.
    for times in [2, 3] {
        screen.revisit();
        screen.until(CHECKING);
        vault.wait_for_read(times);
    }
    assert_eq!(screen.server.count(), 0);
    screen.server.reply(200, json!({"login":"mock-user"}));
    vault.hold.store(false, SeqCst);
    screen.until("GitHub · @mock-user");
    assert_eq!((vault.read(), screen.server.count()), (3, 1));
}

#[test]
fn f2082_a_missing_saved_account_is_no_error_and_is_not_looked_for_again() {
    let vault = Arc::new(Memory::default());
    let mut screen = Screen::new(Some(vault.clone()));
    screen.click("Connections");
    for _ in 0..2 {
        screen.until("Connect to GitHub");
        assert!(!screen.shows(NONE) && !screen.shows(RETRY));
        screen.revisit();
    }
    assert_eq!((vault.read(), screen.server.count()), (1, 0));
}

#[test]
fn f2082_github_out_of_reach_keeps_the_connection_for_the_next_visit() {
    // GitHubThemeRegistry.Connection.cs:111-114.
    let (vault, mut screen) = saved();
    screen.click("Connections");
    screen.until("Connect to GitHub");
    assert!(!screen.shows(FAILED) && screen.shows(RETRY));
    for (status, body) in [(503, json!({})), (403, json!({})), (200, json!([]))] {
        screen.server.reply(status, body);
        screen.revisit();
        screen.until("Connect to GitHub");
        assert!(!screen.shows(FAILED));
    }
    assert_eq!((vault.read(), screen.server.count()), (4, 4));
    // Asked for, the same check says what went wrong.
    screen.click(RETRY);
    screen.until(FAILED);
    screen.server.reply(200, json!({"login":"mock-user"}));
    screen.revisit();
    screen.until("GitHub · @mock-user");
    assert!(!screen.shows(FAILED));
    assert!(vault.stored.load(SeqCst));
    assert_eq!(vault.deletes.load(SeqCst), 0);
}

#[test]
fn f2082_a_refusing_store_is_asked_again_only_by_the_user() {
    // GitHubThemeRegistry.Connection.cs:94-95 leaves the check done, as the store may have asked
    // for the user's password.
    let (vault, mut screen) = saved();
    vault.unreadable.store(true, SeqCst);
    let unread = "Could not read the saved connection from the system password store.";
    screen.click("Connections");
    screen.until("Connect to GitHub");
    assert!(!screen.shows(unread));
    screen.revisit();
    screen.until("Connect to GitHub");
    assert_eq!(vault.read(), 1);
    screen.click(RETRY);
    screen.until(unread);
    vault.unreadable.store(false, SeqCst);
    vault.stored.store(false, SeqCst);
    screen.click(RETRY);
    screen.until(NONE);
    assert!(!screen.shows(RETRY));
    assert_eq!((vault.read(), screen.server.count()), (3, 0));
}

#[test]
fn f2082_a_revoked_connection_is_removed_by_the_check() {
    let (vault, mut screen) = saved();
    screen.server.reply(401, json!({}));
    screen.click("Connections");
    screen.until("GitHub rejected the connection. Connect again.");
    screen.until("Connect to GitHub");
    assert!(!vault.stored.load(SeqCst));
    screen.revisit();
    screen.until("Connect to GitHub");
    assert!(!screen.shows(RETRY));
    assert_eq!((vault.read(), screen.server.count()), (1, 1));
}

#[test]
fn f2082_a_chosen_theme_waits_for_the_check_and_then_for_an_account() {
    let choose = |screen: &mut Screen| {
        screen.theme();
        screen.menu("Synthetic Night");
        screen.click("Submit theme…");
    };
    let (vault, mut screen) = saved();
    screen.server.reply(200, json!({"login":"mock-user"}));
    choose(&mut screen);
    let review = screen.until("Open pull request");
    assert!(node(&review, "GitHub · @mock-user").is_some());
    assert!(node(&review, "Open pull request").unwrap().1.is_disabled());
    assert_eq!((vault.read(), screen.server.count()), (1, 1));

    let empty = Arc::new(Memory::default());
    let mut screen = Screen::new(Some(empty.clone()));
    choose(&mut screen);
    screen.until("Connect to GitHub");
    assert!(!screen.shows(NONE));
    assert_eq!((empty.read(), screen.server.count()), (1, 0));
}

#[test]
fn f2082_the_check_does_not_hide_why_a_theme_was_refused() {
    let (_, mut screen) = saved();
    screen.settings.connections.error = Some(Error::InvalidTheme);
    screen.server.reply(200, json!({"login":"mock-user"}));
    screen.click("Connections");
    screen.until("GitHub · @mock-user");
    assert!(screen.shows("Could not prepare the theme for publication."));
}

#[test]
fn f2082_disconnect_also_removes_a_saved_connection_the_check_could_not_reach() {
    // GitHubThemeRegistry.Connection.cs:56-63 deletes it whatever this run knows about it.
    let (vault, mut screen) = saved();
    screen.click("Connections");
    screen.until(RETRY);
    vault.refused.store(true, SeqCst);
    screen.server.grant();
    screen.click("Connect to GitHub");
    screen.until(
        "Connected for this session only. The password store is unavailable or refused the save.",
    );
    screen.click("Disconnect");
    screen.until("Retry removal");
    vault.refused.store(false, SeqCst);
    screen.click("Retry removal");
    screen.until("Connect to GitHub");
    assert!(!vault.stored.load(SeqCst));
    assert_eq!(vault.deletes.load(SeqCst), 2);
}
