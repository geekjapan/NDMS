// SPDX-License-Identifier: AGPL-3.0-only

use super::{NotaEngine, NotaTrackInfo, access};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

// The UI polls the same rows until an edit lands. Keep a bounded set of copied
// values per caller, never a reference to the engine or its project.
#[derive(Clone, Copy)]
struct Row {
    handle: usize,
    index: usize,
    epoch: u64,
    info: NotaTrackInfo,
}

thread_local! {
    static ROWS: [Cell<Option<Row>>; 64] = const { [const { Cell::new(None) }; 64] };
}

static EPOCH: AtomicU64 = AtomicU64::new(0);

pub(super) fn invalidate() {
    let _ = EPOCH.fetch_update(Ordering::Release, Ordering::Relaxed, |n| n.checked_add(1));
}

pub(super) fn read(handle: *const NotaEngine, index: usize) -> Option<NotaTrackInfo> {
    // Tag the row before locking. A concurrent edit or destroy during the slow
    // path invalidates that read even when the caller publishes it much later.
    let epoch = EPOCH.load(Ordering::Acquire);
    ROWS.with(|rows| {
        let slot = &rows[index % rows.len()];
        if let Some(row) = slot.get()
            && epoch != u64::MAX
            && row.epoch == epoch
            && row.handle == handle.addr()
            && row.index == index
        {
            return Some(row.info);
        }
        let info = access(handle, None, None, |engine| engine.track_info(index))?;
        slot.set(Some(Row {
            handle: handle.addr(),
            index,
            epoch,
            info,
        }));
        Some(info)
    })
}

#[cfg(test)]
mod tests {
    use crate::*;
    use std::mem::MaybeUninit;

    fn read(handle: *mut NotaEngine, index: i32) -> Option<NotaTrackInfo> {
        let mut out = MaybeUninit::uninit();
        let ok = unsafe { nota_engine_get_track_info(handle, index, out.as_mut_ptr()) };
        (ok == 1).then(|| unsafe { out.assume_init() })
    }

    #[test]
    fn repeated_reads_follow_cross_thread_edits_history_and_handle_lifetime() {
        let handle = nota_engine_create();
        let first = nota_engine_add_audio_track(handle);
        let second = nota_engine_add_audio_track(handle);
        let other = nota_engine_create();
        let other_id = nota_engine_add_audio_track(other);
        assert_eq!(read(handle, 0).unwrap().id, first);
        assert_eq!(read(handle, 1).unwrap().id, second);
        let address = handle.addr();
        std::thread::spawn(move || {
            let handle = std::ptr::without_provenance_mut(address);
            assert_eq!(nota_track_set_volume(handle, first, 0.625), NotaResult::Ok);
            assert_eq!(read(handle, 0).unwrap().volume, 0.625);
        })
        .join()
        .unwrap();
        assert_eq!(read(handle, 0).unwrap().volume, 0.625);
        assert_eq!(read(other, 0).unwrap().id, other_id);
        assert_eq!(read(other, 0).unwrap().volume, 1.0);
        assert_eq!(read(handle, 0).unwrap().volume, 0.625);
        assert_eq!(
            tracks::nota_engine_move_track(handle, second, 0),
            NotaResult::Ok
        );
        assert_eq!(read(handle, 0).unwrap().id, second);
        assert_eq!(read(handle, 1).unwrap().id, first);
        assert_eq!(history::nota_engine_undo(handle), NotaResult::Ok);
        assert_eq!(read(handle, 0).unwrap().id, first);
        assert_eq!(history::nota_engine_redo(handle), NotaResult::Ok);
        assert_eq!(read(handle, 0).unwrap().id, second);
        nota_engine_reset(handle);
        assert!(read(handle, 0).is_none());
        let next = nota_engine_add_audio_track(handle);
        assert_eq!(read(handle, 0).unwrap().id, next);
        assert!(read(handle, i32::MAX).is_none());
        std::thread::spawn(move || {
            nota_engine_destroy(std::ptr::without_provenance_mut(address));
        })
        .join()
        .unwrap();
        assert!(read(handle, 0).is_none());
        nota_engine_destroy(other);
    }
}
