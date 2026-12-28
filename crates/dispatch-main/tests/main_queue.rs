// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(target_os = "macos")]
fn main() {
    use std::ffi::c_void;
    use std::thread;
    use std::time::{Duration, Instant};

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source: u8) -> i32;
    }

    let main_thread = thread::current().id();
    let worker = thread::spawn(move || {
        assert_ne!(thread::current().id(), main_thread);
        let value = String::from("main queue result");
        dispatch::Queue::main().exec_sync(move || (thread::current().id(), value))
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    while !worker.is_finished() {
        assert!(
            Instant::now() < deadline,
            "main queue call did not complete"
        );
        // SAFETY: The process main thread runs a bounded iteration in the system's default mode.
        unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, 1) };
    }

    let (execution_thread, value) = worker.join().unwrap();
    assert_eq!(execution_thread, main_thread);
    assert_eq!(value, "main queue result");
    println!("worker received the value produced on the process main thread");
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("SKIP: the main queue test requires macOS");
}
