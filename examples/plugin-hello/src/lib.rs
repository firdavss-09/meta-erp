//! Example meta-erp plugin with a manifest (block 4, v1.0):
//! approves every posting, with a note the engine reports in the
//! post summary — so you can see the plugin actually ran.
//!
//! The ABI the engine expects (see src/plugins.rs):
//!   memory  — the module's linear memory, exported.
//!   alloc(size: i32) -> i32 — bump-allocate `size` bytes, return
//!     the offset.
//!   run(ptr: i32, len: i32) -> i32 — the input JSON is at [ptr,
//!     ptr+len); write the output JSON at the same ptr and return
//!     its length (or a negative number to signal a host-level
//!     failure).
//! The output JSON is {"ok": true} (optional "note") or
//! {"ok": false, "error": "..."}.
//!
//! The module declares no imports (sandboxed: no host, network or
//! filesystem access) and every call has a fuel limit of 10M units.

use core::ptr;

static mut HEAP: usize = 1024;

#[no_mangle]
pub extern "C" fn alloc(size: usize) -> usize {
    unsafe {
        let ptr = HEAP;
        HEAP += size;
        ptr
    }
}

#[no_mangle]
pub extern "C" fn run(ptr: *mut u8, _len: usize) -> i32 {
    let out = br#"{"ok": true, "note": "hello plugin: posting approved"}"#;
    unsafe {
        ptr::copy_nonoverlapping(out.as_ptr(), ptr, out.len());
    }
    out.len() as i32
}

/// Keep the linker from discarding the memory export helpers.
#[no_mangle]
pub extern "C" fn _meta_erp_plugin() {}
