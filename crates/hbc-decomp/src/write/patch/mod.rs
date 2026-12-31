// Patch an existing Hermes bytecode image (hermes_rs issue #10 class).
//
// Split by concern: `strings` (string table edits, same-length and resize),
// `body` (a function's code with its jumps and tables), `functions` (whole
// function body replace), `inject` (stub injection).

use crate::write::serialize::SerializeOptions;

pub mod body;
pub mod functions;
pub mod inject;
pub mod strings;

pub use body::{rewrite_function, Body, Line, Slot};
pub use functions::patch_function_body;
pub use inject::{inject_stub, InjectStubKind};
pub use strings::{patch_string_by_id, patch_string_replace};

#[derive(Debug, Clone, Default)]
pub struct PatchOptions {
    pub serialize: SerializeOptions,
}
