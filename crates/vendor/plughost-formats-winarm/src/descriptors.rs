//! The file descriptors plugins have the host wait on, which Linux has no system event loop for.

use std::os::fd::RawFd;

/// Those of `watched`, each with the `poll` events it waits for, that have events now, with the
/// events they have: `POLLHUP` and `POLLERR` among them, which are not asked for.
pub(crate) fn ready(watched: impl IntoIterator<Item = (RawFd, i16)>) -> Vec<(RawFd, i16)> {
    let mut polled: Vec<libc::pollfd> = watched
        .into_iter()
        .map(|(fd, events)| libc::pollfd {
            fd,
            events,
            revents: 0,
        })
        .collect();
    if polled.is_empty() {
        return Vec::new();
    }
    let Ok(count) = libc::nfds_t::try_from(polled.len()) else {
        return Vec::new();
    };
    // SAFETY: `polled` is a local array of `count` pollfd entries; a zero timeout returns at once.
    if unsafe { libc::poll(polled.as_mut_ptr(), count, 0) } <= 0 {
        return Vec::new();
    }
    polled
        .iter()
        .filter(|entry| entry.revents & !libc::POLLNVAL != 0)
        .map(|entry| (entry.fd, entry.revents))
        .collect()
}
