//! Example rift WASM plugin.
//!
//! Build with:
//!   rustup target add wasm32-unknown-unknown  # one-time setup
//!   cd examples/hello_plugin
//!   cargo build --target wasm32-unknown-unknown --release
//!
//! The .wasm file will be at:
//!   target/wasm32-unknown-unknown/release/hello_plugin.wasm

// Host functions provided by rift (imported from "rift" module)
#[link(wasm_import_module = "rift")]
#[allow(dead_code)]
extern "C" {
    fn term_cols() -> i32;
    fn term_rows() -> i32;
    fn term_cursor_row() -> i32;
    fn term_cursor_col() -> i32;
    fn term_write(ptr: *const u8, len: i32);
    fn term_log(ptr: *const u8, len: i32);
}

fn log(msg: &str) {
    unsafe {
        term_log(msg.as_ptr(), msg.len() as i32);
    }
}

#[allow(dead_code)]
fn write_pty(data: &[u8]) {
    unsafe {
        term_write(data.as_ptr(), data.len() as i32);
    }
}

/// Called once when the plugin is loaded. Return 0 for success.
#[no_mangle]
pub extern "C" fn init() -> i32 {
    let cols = unsafe { term_cols() };
    let rows = unsafe { term_rows() };
    log(&format!("Hello from WASM plugin! Terminal is {cols}x{rows}"));
    0
}

/// Called when the terminal receives output from the PTY.
/// `ptr` and `len` describe a byte slice in WASM linear memory
/// (allocated by the host via our exported `malloc`).
///
/// # Safety
/// When `ptr` is non-null and `len > 0`, `ptr` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn on_output(ptr: *const u8, len: i32) {
    if ptr.is_null() || len <= 0 {
        return;
    }
    let data = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    // Example: detect "error" in output and log it
    if let Ok(text) = std::str::from_utf8(data) {
        if text.to_lowercase().contains("error") {
            log(&format!("Detected error in output: {}", text.trim()));
        }
    }
}

/// Called when the user presses a key (before it's sent to PTY).
///
/// # Safety
/// When `ptr` is non-null and `len > 0`, `ptr` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn on_key(ptr: *const u8, len: i32) {
    if ptr.is_null() || len <= 0 {
        return;
    }
    let _data = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    // Example: could intercept specific key sequences here
}

/// Returns a pointer to a null-terminated plugin name string.
#[no_mangle]
pub extern "C" fn plugin_name() -> *const u8 {
    c"hello-plugin".as_ptr().cast::<u8>()
}

/// Returns a pointer to a null-terminated version string.
#[no_mangle]
pub extern "C" fn plugin_version() -> *const u8 {
    c"0.1.0".as_ptr().cast::<u8>()
}

// ── Memory allocator exports (required by host to pass data) ──

#[cfg_attr(target_arch = "wasm32", no_mangle)]
#[allow(
    unknown_lints,
    suspicious_runtime_symbol_definitions,
    invalid_runtime_symbol_definitions
)]
pub extern "C" fn malloc(size: i32) -> *mut u8 {
    if size <= 0 {
        return std::ptr::null_mut();
    }
    let Ok(layout) = std::alloc::Layout::from_size_align(size as usize, 1) else {
        return std::ptr::null_mut();
    };
    unsafe { std::alloc::alloc(layout) }
}

/// Frees a buffer previously allocated by [`malloc`].
///
/// # Safety
/// When `ptr` is non-null and `size > 0`, `ptr` must have been allocated by [`malloc`] with `size`.
#[cfg_attr(target_arch = "wasm32", no_mangle)]
#[allow(
    unknown_lints,
    suspicious_runtime_symbol_definitions,
    invalid_runtime_symbol_definitions
)]
pub unsafe extern "C" fn free(ptr: *mut u8, size: i32) {
    if ptr.is_null() || size <= 0 {
        return;
    }
    let Ok(layout) = std::alloc::Layout::from_size_align(size as usize, 1) else {
        return;
    };
    unsafe { std::alloc::dealloc(ptr, layout) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malloc_and_free_guard_zero_negative_and_null() {
        assert!(malloc(0).is_null());
        assert!(malloc(-16).is_null());
        unsafe {
            free(std::ptr::null_mut(), 0);
            free(std::ptr::null_mut(), -16);
            free(std::ptr::null_mut(), 32);
        }

        let p = malloc(64);
        assert!(!p.is_null());
        unsafe {
            free(p, 0); // zero size is safely ignored without UB
            free(p, 64);
        }
    }
}
