//! Example meta-erp plugin (step 9.5): rejects postings whose total
//! exceeds 1000. It scans the input JSON for the top-level "total"
//! field (the only "total" key in the document the engine sends)
//! and compares it, in plain f64, against the limit.

use core::ptr;
use core::slice;
use core::str;

static mut HEAP: usize = 1024;

#[no_mangle]
pub extern "C" fn alloc(size: usize) -> usize {
    unsafe {
        let ptr = HEAP;
        HEAP += size;
        ptr
    }
}

fn write_out(ptr: *mut u8, out: &[u8]) -> i32 {
    unsafe {
        ptr::copy_nonoverlapping(out.as_ptr(), ptr, out.len());
    }
    out.len() as i32
}

#[no_mangle]
pub extern "C" fn run(ptr: *mut u8, len: usize) -> i32 {
    let input = unsafe { slice::from_raw_parts(ptr, len) };
    // Find `"total":` and read the number that follows it.
    let needle = b"\"total\":";
    let mut total: f64 = 0.0;
    let mut i = 0;
    while i + needle.len() <= input.len() {
        if &input[i..i + needle.len()] == needle {
            let mut j = i + needle.len();
            while j < input.len() && (input[j] == b' ' || input[j] == b'\t') {
                j += 1;
            }
            let start = j;
            while j < input.len()
                && (input[j].is_ascii_digit()
                    || input[j] == b'.'
                    || input[j] == b'-'
                    || input[j] == b'e'
                    || input[j] == b'E'
                    || input[j] == b'+')
            {
                j += 1;
            }
            if let Ok(text) = str::from_utf8(&input[start..j]) {
                total = text.parse::<f64>().unwrap_or(0.0);
            }
            break;
        }
        i += 1;
    }
    if total > 1000.0 {
        write_out(ptr, br#"{"ok": false, "error": "total exceeds 1000"}"#)
    } else {
        write_out(ptr, br#"{"ok": true, "note": "total within limit"}"#)
    }
}

#[no_mangle]
pub extern "C" fn _meta_erp_plugin() {}
