//! Hand-rolled JS/WASM interop for the Tizen web widget — no
//! wasm-bindgen/wasm-pack toolchain, so `cargo build --target
//! wasm32-unknown-unknown` alone produces the deployable module and the
//! shim (web/shim.js) stays a plain script.
//!
//! Direction conventions (single-threaded WASM, one call at a time):
//!
//! - Rust -> JS: the wrapper passes (pointer, length) of bytes that live in
//!   Rust-owned memory; the JS shim reads them synchronously during the
//!   call, so no copying is needed.
//! - JS -> Rust: strings are written by the shim into the fixed [`SCRATCH`]
//!   region below and handed to an export as (pointer, length). The export
//!   consumes the bytes before returning, so one scratch slot is enough.
//!
//! On non-wasm targets (host `cargo check`/`cargo test`) the imports get
//! no-op stub definitions so the crate links on the desktop toolchain; the
//! real implementations only exist in the shim.

/// Size of the fixed scratch region the JS side writes strings into before
/// calling a Rust export. 8 MiB comfortably holds any catalog/detail JSON
/// response or rendered HTML the app moves across the boundary.
pub const SCRATCH_SIZE: usize = 8 * 1024 * 1024;

static mut SCRATCH: [u8; SCRATCH_SIZE] = [0; SCRATCH_SIZE];

/// Base address of the scratch region (the shim writes response bodies and
/// form values there).
#[unsafe(no_mangle)]
pub extern "C" fn mk_scratch() -> *mut u8 {
    // addr_of_mut on a static is safe in edition 2024 (no dereference).
    std::ptr::addr_of_mut!(SCRATCH).cast::<u8>()
}

// ---------------------------------------------------------------- imports

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "env")]
unsafe extern "C" {
    /// Start one async fetch; the shim reports the outcome through
    /// [`mk_fetch_done`] / [`mk_fetch_failed`]. Blob layout:
    /// `METHOD\0URL\0BODY\0TIMEOUT_MS`.
    fn mk_fetch(id: i32, blob_ptr: *const u8, blob_len: usize);
    /// Replace the widget UI with the given HTML (the shim sets it as the
    /// `#stage` inner HTML and moves DOM focus to the `.focused` element).
    fn mk_render(html_ptr: *const u8, html_len: usize);
    /// One player command; blob layout `CMD` or `CMD\0ARG`.
    fn mk_video(blob_ptr: *const u8, blob_len: usize);
    /// Persist key/value pairs (localStorage); blob layout
    /// `KEY\0VALUE\0KEY\0VALUE...` — an empty value removes the key.
    fn mk_storage(blob_ptr: *const u8, blob_len: usize);
    /// Debug log line (the shim prefixes it and forwards to console.log,
    /// the web-inspector stand-in for the Roku channel's debug prints).
    fn mk_console(msg_ptr: *const u8, msg_len: usize);
    /// Leave the app (the shim calls the Tizen application exit).
    fn mk_exit();
}

// Host-side no-op stand-ins so the crate links for `cargo test` /
// `cargo check` on the desktop target.
#[cfg(not(target_arch = "wasm32"))]
/// # Safety
///
/// Host-side no-op stand-in: dereferences nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_fetch(_id: i32, _blob_ptr: *const u8, _blob_len: usize) {}

#[cfg(not(target_arch = "wasm32"))]
/// # Safety
///
/// Host-side no-op stand-in: dereferences nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_render(_html_ptr: *const u8, _html_len: usize) {}

#[cfg(not(target_arch = "wasm32"))]
/// # Safety
///
/// Host-side no-op stand-in: dereferences nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_video(_blob_ptr: *const u8, _blob_len: usize) {}

#[cfg(not(target_arch = "wasm32"))]
/// # Safety
///
/// Host-side no-op stand-in: dereferences nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_storage(_blob_ptr: *const u8, _blob_len: usize) {}

#[cfg(not(target_arch = "wasm32"))]
/// # Safety
///
/// Host-side no-op stand-in: dereferences nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_console(_msg_ptr: *const u8, _msg_len: usize) {}

#[cfg(not(target_arch = "wasm32"))]
/// # Safety
///
/// Host-side no-op stand-in: dereferences nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_exit() {}

// ---------------------------------------------------------------- exports

use crate::app;

/// Copy a JS-written string out of the scratch region.
///
/// # Safety
///
/// `ptr`/`len` must describe `len` readable bytes at `ptr` inside the wasm
/// linear memory (the shim writes them there right before calling an
/// export); a null pointer with length 0 is also accepted.
pub unsafe fn scratch_read(ptr: *const u8, len: usize) -> String {
    if ptr.is_null() || len == 0 {
        return String::new();
    }
    // SAFETY: covered by the function's own contract.
    unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned() }
}

/// Widget launch: `SERVER_URL\0REMEMBER_URL\0REMEMBER_USER\0REMEMBER_PASS\0PAGE_ORIGIN`.
///
/// # Safety
///
/// `blob_ptr`/`blob_len` must describe the startup blob the shim wrote
/// into the scratch region (or null/0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_startup(blob_ptr: *const u8, blob_len: usize) {
    // SAFETY: per the function contract.
    app::startup(&unsafe { scratch_read(blob_ptr, blob_len) });
}

/// One remote-control key event. `now_ms` is `performance.now()` rounded to
/// whole milliseconds so long-press detection does not depend on tick timing.
#[unsafe(no_mangle)]
pub extern "C" fn mk_key(code: i32, press: i32, repeat: i32, now_ms: i64) {
    app::on_key(code, press != 0, repeat != 0, now_ms);
}

/// Timer tick (the shim runs one every 250 ms): drives the position
/// reporter and the HLS readiness poll — WASM has no timer of its own.
#[unsafe(no_mangle)]
pub extern "C" fn mk_tick(now_ms: i64) {
    app::on_tick(now_ms);
}

/// A fetch finished; the body lives in the scratch region.
///
/// # Safety
///
/// `blob_ptr`/`blob_len` must describe the response body the shim wrote
/// into the scratch region (or null/0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_fetch_done(id: i32, status: i32, blob_ptr: *const u8, blob_len: usize) {
    // SAFETY: per the function contract.
    app::on_fetch_done(id, status, &unsafe { scratch_read(blob_ptr, blob_len) });
}

/// A fetch failed (network error or the shim's timeout abort).
#[unsafe(no_mangle)]
pub extern "C" fn mk_fetch_failed(id: i32) {
    app::on_fetch_failed(id);
}

/// One `<video>` element event; see [`app::on_video_event`] for the kinds.
#[unsafe(no_mangle)]
pub extern "C" fn mk_video_event(kind: i32, value: f64) {
    app::on_video_event(kind, value);
}

/// The login form submitted (native Enter/click): `USER\0PASS\0REMEMBER`.
///
/// # Safety
///
/// `blob_ptr`/`blob_len` must describe the form values the shim wrote
/// into the scratch region (or null/0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_login_submit(blob_ptr: *const u8, blob_len: usize) {
    // SAFETY: per the function contract.
    app::on_login_submit(&unsafe { scratch_read(blob_ptr, blob_len) });
}

/// The server form submitted: `SERVER_URL`.
///
/// # Safety
///
/// `blob_ptr`/`blob_len` must describe the form value the shim wrote into
/// the scratch region (or null/0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mk_server_submit(blob_ptr: *const u8, blob_len: usize) {
    // SAFETY: per the function contract.
    app::on_server_submit(&unsafe { scratch_read(blob_ptr, blob_len) });
}

/// The server form's Cancel button.
#[unsafe(no_mangle)]
pub extern "C" fn mk_server_cancel() {
    app::on_server_cancel();
}

// ------------------------------------------------------- host call wrappers

/// Start one fetch; `timeout_ms` aborts it shim-side (the Roku tasks'
/// `wait(timeout)` equivalent).
pub fn fetch_start(id: i32, method: &str, url: &str, body: &str, timeout_ms: u64) {
    let mut blob = String::with_capacity(method.len() + url.len() + body.len() + 32);
    blob.push_str(method);
    blob.push('\0');
    blob.push_str(url);
    blob.push('\0');
    blob.push_str(body);
    blob.push('\0');
    blob.push_str(&timeout_ms.to_string());
    unsafe { mk_fetch(id, blob.as_ptr(), blob.len()) }
}

/// Replace the widget UI.
pub fn render(html: &str) {
    unsafe { mk_render(html.as_ptr(), html.len()) }
}

/// One player command (`show`, `hide`, `play`, `pause`, `stop`, `src`,
/// `seek`, `seekdelta`, `toggle`); arguments are NUL-separated by the caller.
pub fn video_command(blob: &str) {
    unsafe { mk_video(blob.as_ptr(), blob.len()) }
}

/// Persist key/value pairs; an empty value removes the key.
pub fn storage_set(pairs: &[(&str, &str)]) {
    let mut blob = String::new();
    for (key, value) in pairs {
        blob.push_str(key);
        blob.push('\0');
        blob.push_str(value);
        blob.push('\0');
    }
    unsafe { mk_storage(blob.as_ptr(), blob.len()) }
}

/// Debug log line (web inspector console).
pub fn console(message: &str) {
    unsafe { mk_console(message.as_ptr(), message.len()) }
}

/// Leave the app (Back on the categories/login views, like Roku exiting
/// the channel).
pub fn exit() {
    unsafe { mk_exit() }
}
