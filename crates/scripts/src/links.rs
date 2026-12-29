// SPDX-License-Identifier: AGPL-3.0-only

//! CV and Arp CC links, so that a staged transfer can report the ones it cuts.

use ndms_session::{DeviceId, LinkEnd, ModulationLink, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};

const MAX_LINKS: usize = 4096;

/// `None` when the project has more links than a snapshot holds.
#[derive(Deserialize, Serialize)]
pub(crate) struct Links(Option<Vec<Link>>);

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Link {
    /// An Arp or a rack addresses its CC target on its own track, so even a copy loses it.
    cc: bool,
    from: (u32, LinkEnd),
    to: (u32, LinkEnd),
}

impl Default for Links {
    fn default() -> Self {
        Self(Some(Vec::new()))
    }
}

impl Link {
    fn ends(&self) -> [(u32, LinkEnd); 2] {
        [self.from, self.to]
    }
}

impl Links {
    pub(crate) fn capture(session: &ProjectSession, ids: &[(u32, TrackId)]) -> Self {
        let public = |(track, end): (TrackId, LinkEnd)| {
            if track == TrackId::MASTER {
                return Some((0, end));
            }
            let &(id, _) = ids.iter().find(|(_, own)| *own == track)?;
            Some((id, end))
        };
        let mut links = Vec::new();
        for ModulationLink { cc, from, to } in session.modulation_links() {
            let (Some(from), Some(to)) = (public(from), public(to)) else {
                continue;
            };
            if links.len() == MAX_LINKS {
                return Self(None);
            }
            links.push(Link { cc, from, to });
        }
        Self(Some(links))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.as_ref().is_some_and(Vec::is_empty)
    }

    pub(crate) fn remove_track(&mut self, track: u32) {
        self.cut(|link| link.ends().iter().any(|&(owner, _)| owner == track));
    }

    pub(crate) fn remove_device(&mut self, device: DeviceId) {
        self.cut(|link| touches(link, device));
    }

    pub(crate) fn transfer_effect(
        &mut self,
        device: DeviceId,
        copy: bool,
    ) -> Result<bool, &'static str> {
        let links = self.current()?;
        Ok(if copy {
            links
                .iter()
                .any(|link| link.cc && link.from.1 == LinkEnd::Effect(device))
        } else {
            self.cut(|link| touches(link, device))
        })
    }

    /// Every link to a device in the instrument rack goes with the rack.
    pub(crate) fn remove_instrument(&mut self, track: u32) -> bool {
        self.cut(|link| link.ends().contains(&(track, LinkEnd::RackChild)))
    }

    /// The arriving instrument keeps the CC links inside its rack. The replaced rack loses
    /// every link to its children. Links to an instrument itself stay with their track.
    pub(crate) fn transfer_instrument(
        &mut self,
        source: u32,
        target: u32,
        copy: bool,
    ) -> Result<bool, &'static str> {
        self.current()?;
        let child = |track| (track, LinkEnd::RackChild);
        let mut dropped = self.remove_instrument(target);
        let mut inside = Vec::new();
        for link in self.current()?.iter().filter(|link| link.cc) {
            if link.from == child(source) {
                if link.to == child(source) {
                    inside.push(Link {
                        from: child(target),
                        to: child(target),
                        ..*link
                    });
                } else {
                    dropped = true;
                }
            }
        }
        if !copy {
            self.remove_track(source);
        }
        self.0
            .iter_mut()
            .for_each(|links| links.append(&mut inside));
        Ok(dropped)
    }

    fn current(&self) -> Result<&[Link], &'static str> {
        self.0
            .as_deref()
            .ok_or("modulation links exceed the script snapshot limit")
    }

    fn cut(&mut self, matching: impl Fn(&Link) -> bool) -> bool {
        self.0.as_mut().is_some_and(|links| {
            let count = links.len();
            links.retain(|link| !matching(link));
            links.len() != count
        })
    }
}

fn touches(link: &Link, device: DeviceId) -> bool {
    link.ends()
        .iter()
        .any(|&(_, end)| end == LinkEnd::Effect(device))
}
