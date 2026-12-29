// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    AudioTimeStamp, AudioUnit, AudioUnitRender, AudioUnitRenderActionFlags, CFString, FRAMES,
    MidiEvent, MusicDeviceMIDIEvent, NonNull, PluginError, StereoBuffers, c_void, status,
};

unsafe extern "C" {
    fn ndms_au_attach(
        uid: *const CFString,
        render: unsafe extern "C" fn(*mut c_void),
    ) -> *mut c_void;
    fn ndms_au_render(worker: *mut c_void, job: *mut c_void);
    fn ndms_au_detach(worker: *mut c_void);
}

pub(super) struct Workgroup {
    worker: NonNull<c_void>,
    uid: String,
}

impl Workgroup {
    pub(super) fn update(current: &mut Option<Self>, uid: Option<String>) {
        if current.as_ref().map(|group| group.uid.as_str()) == uid.as_deref() {
            return;
        }
        *current = None;
        let Some(uid) = uid else { return };
        if !objc2::available!(macos = 11.0) || uid.is_empty() || uid.contains('\0') {
            return;
        }
        let name = CFString::from_str(&uid);
        let raw = unsafe { ndms_au_attach(&*name, perform) };
        *current = NonNull::new(raw).map(|worker| Self { worker, uid });
    }
}

impl Drop for Workgroup {
    fn drop(&mut self) {
        unsafe { ndms_au_detach(self.worker.as_ptr()) };
    }
}

struct Render<'a> {
    unit: AudioUnit,
    time: &'a mut AudioTimeStamp,
    buffers: &'a mut StereoBuffers,
    midi: &'a [MidiEvent],
    result: (&'static str, i32),
}

pub(super) fn render(
    group: Option<&mut Workgroup>,
    unit: AudioUnit,
    time: &mut AudioTimeStamp,
    buffers: &mut StereoBuffers,
    midi: &[MidiEvent],
) -> Result<(), PluginError> {
    let mut job = Render {
        unit,
        time,
        buffers,
        midi,
        result: ("AudioUnitRender", 0),
    };
    let raw = std::ptr::from_mut(&mut job).cast();
    // The host serializes AU requests. Both paths finish all callbacks before
    // returning the stack buffers and the AU context to the control thread.
    unsafe {
        match group {
            Some(group) => ndms_au_render(group.worker.as_ptr(), raw),
            None => perform(raw),
        }
    }
    status(job.result.0, job.result.1)
}

unsafe extern "C" fn perform(raw: *mut c_void) {
    let job = unsafe { &mut *raw.cast::<Render<'_>>() };
    for event in job.midi {
        let [message, data1, data2] = event.data.map(u32::from);
        let result =
            unsafe { MusicDeviceMIDIEvent(job.unit, message, data1, data2, event.frame_offset) };
        if result != 0 {
            job.result = ("MusicDeviceMIDIEvent", result);
            return;
        }
    }
    let mut flags = AudioUnitRenderActionFlags::empty();
    job.result.1 = unsafe {
        AudioUnitRender(
            job.unit,
            &mut flags,
            NonNull::from(&mut *job.time),
            0,
            FRAMES,
            NonNull::from(&mut *job.buffers).cast(),
        )
    };
}
