// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::time::{Duration, Instant};

pub(crate) fn publish(
    panel: &mut ScriptPanel,
    session: &mut ProjectSession,
    index: usize,
    keep: bool,
) {
    let ctx = Context::default();
    for intent in [
        Intent::Review(index),
        Intent::Approve,
        Intent::Inspect,
        Intent::Publish,
        Intent::KeepPublished,
    ] {
        if matches!(intent, Intent::KeepPublished) && !keep {
            break;
        }
        panel.dispatch(
            ScriptAction {
                stamp: session.stamp(),
                intent,
            },
            session,
            &ctx,
            ScriptTransport::default(),
        );
        let end = Instant::now() + Duration::from_secs(5);
        while panel.pending.is_some() || panel.pending_approval.is_some() {
            assert!(Instant::now() < end);
            panel.poll(session, &ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Some(Err(error)) = &panel.feedback {
            panic!("{error}");
        }
    }
}
