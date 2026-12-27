//! VST3 hosting.

pub(crate) mod audio;
mod buffers;
mod editor;
mod engine;
mod errors;
mod event_ports;
mod host;
mod input_notes;
mod instance;
mod midi_learn;
mod module;
mod no_controller;
mod note_expression;
mod parameter_cache;
mod plugin;
mod preset;
#[cfg(target_os = "linux")]
mod run_loop;
mod uid;

pub use engine::Processor;
pub(crate) use errors::Vst3Error;
pub use module::Module;
pub use plugin::Plugin;
pub use preset::Preset;

/// The type of the SDK's enum constants, as C compilers give a plain `enum`: `int` on Windows and
/// `unsigned int` elsewhere.
#[cfg(target_os = "windows")]
type EnumConstant = std::ffi::c_int;
#[cfg(not(target_os = "windows"))]
type EnumConstant = std::ffi::c_uint;

/// An SDK enum constant as the `int32` that fields and calls take.
#[cfg(target_os = "windows")]
const fn int32(value: EnumConstant) -> i32 {
    value
}

/// An SDK enum constant as the `int32` that fields and calls take.
#[cfg(not(target_os = "windows"))]
const fn int32(value: EnumConstant) -> i32 {
    value.cast_signed()
}

/// An SDK enum constant as the `uint32` that fields and calls take.
#[cfg(target_os = "windows")]
const fn uint32(value: EnumConstant) -> u32 {
    value.cast_unsigned()
}

/// An SDK enum constant as the `uint32` that fields and calls take.
#[cfg(not(target_os = "windows"))]
const fn uint32(value: EnumConstant) -> u32 {
    value
}
