//! Example meta-erp plugin (step 9.5): approves every posting.
//! The ABI the engine expects (see src/plugins.rs):
//!   memory  — the module's linear memory, exported.
//!   alloc(size: i32) -> i32 — bump-allocate `size` bytes, return the offset.
//!   run(ptr: i32, len: i32) -> i32 — the input JSON is at [ptr, ptr+len);
//!     write the output JSON at the same ptr and return its length
//!     (or a negative number to signal a host-level failure).
//! The output JSON is {"ok": true} or {"ok": false, "error": "..."},
//! with an optional "note" string the engine reports in the post summary.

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
    let out = br#"{"ok": true}"#;
    unsafe {
        ptr::copy_nonoverlapping(out.as_ptr(), ptr, out.len());
    }
    out.len() as i32
}

/// Keep the linker from discarding the memory export helpers.
#[no_mangle]
pub extern "C" fn _meta_erp_plugin() {}
