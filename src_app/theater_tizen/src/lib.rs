//! theater_tizen: the MediaKraken streaming client for Tizen 5.5+ TVs.
//!
//! A Rust application compiled to WebAssembly (`wasm32-unknown-unknown`)
//! that runs inside the TV's web-app runtime and is packaged as a Tizen
//! widget (`.wgt`). It is the WebAssembly sibling of theater_roku: the
//! same server endpoints, the same view flow and the same playback rules
//! (see [`app`] and the README), with the browser context replacing
//! SceneGraph — HLS playback is a `<video>` element, the session cookie
//! lives in the webview's jar, and persistent settings use localStorage.
//!
//! The JS boundary is hand-rolled (no wasm-bindgen toolchain): see
//! [`interop`] for the import/export surface and web/shim.js for the
//! matching implementation.

pub mod api;
pub mod app;
pub mod interop;
pub mod render;
