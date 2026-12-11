//! Zero-dependency `wasm32-unknown-unknown` FFI kernel for REDUCE (`reduce-lang`).
//!
//! Exposes a compact `extern "C"` ABI (with zero `wasm-bindgen-cli` / `wasm-pack`
//! build dependency) that packs returned UTF-8 JSON buffers as
//! `((ptr as u64) << 32) | (len as u64)` and imports `env.host_now_us` from JS so
//! browser [`RunStats`](reduce_core::RunStats) report real microsecond timings.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::collections::BTreeMap;
use std::ptr::{self, NonNull};

use reduce_core::{Diagnostic, RunConfig, RunReport, RunStats, ValidationReport};

/// Package version reported by [`version_string`] and [`reduce_version`].
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default step budget used when a caller passes `max_steps == 0`.
const DEFAULT_MAX_STEPS: u32 = 2048;

#[cfg(target_arch = "wasm32")]
unsafe extern "C" {
    /// Monotonic microsecond clock provided by the JS host (`performance.now() * 1000`).
    fn host_now_us() -> u64;
}

#[cfg(target_arch = "wasm32")]
#[inline]
fn host_timer_us() -> u64 {
    // SAFETY: Imported from JS `{ env: { host_now_us } }` and returns a pure monotonic u64.
    unsafe { host_now_us() }
}

// ============================================================================
// Pure Rust JSON Serialization Helpers (Shared by WASM FFI & Native Unit Tests)
// ============================================================================

/// Returns the crate version string (e.g. `"0.1.0"`).
#[inline]
pub const fn version_string() -> &'static str {
    VERSION
}

/// Compiles `rules_src`, runs `expr_src` with `max_steps`, and serializes [`RunReport`] to JSON.
pub fn run_reduce_json(rules_src: &str, expr_src: &str, max_steps: u32) -> String {
    let effective_steps = if max_steps == 0 {
        DEFAULT_MAX_STEPS
    } else {
        max_steps
    };
    let config = RunConfig {
        max_steps: effective_steps,
        ..RunConfig::default()
    };

    #[cfg(target_arch = "wasm32")]
    let report = reduce_core::run_reduce_with_timer(rules_src, expr_src, &config, &host_timer_us);

    #[cfg(not(target_arch = "wasm32"))]
    let report = reduce_core::run_reduce(rules_src, expr_src, &config);

    serialize_run_report(&report)
}

/// Validates `rules_src` and serializes [`ValidationReport`] to JSON.
pub fn validate_rules_json(rules_src: &str) -> String {
    let report = reduce_core::validate_rules(rules_src);
    serialize_validation_report(&report)
}

fn serialize_run_report(report: &RunReport) -> String {
    serde_json::to_string(report).unwrap_or_else(|err| {
        format!(
            r#"{{"ok":false,"status":"serialize_error","errors":[{{"stage":"wasm","message":{:?},"line":1,"col":1}}],"passes":[],"trace":[],"final_pretty":"","final_ast":null,"ir_result":null,"rule_hits":{{}},"stats":{{"total_steps":0,"arena_nodes":0,"parse_us":0,"rewrite_us":0,"vm_us":0,"total_us":0}}}}"#,
            err.to_string()
        )
    })
}

fn serialize_validation_report(report: &ValidationReport) -> String {
    serde_json::to_string(report).unwrap_or_else(|err| {
        format!(
            r#"{{"ok":false,"errors":[{{"stage":"wasm","message":{:?},"line":1,"col":1}}],"rules":[]}}"#,
            err.to_string()
        )
    })
}

fn utf8_error_run_report(which: &str, err: std::str::Utf8Error) -> String {
    let report = RunReport {
        ok: false,
        status: "input_error".to_owned(),
        errors: vec![Diagnostic {
            stage: "wasm".to_owned(),
            message: format!("invalid UTF-8 in {which} buffer: {err}"),
            line: 1,
            col: 1,
        }],
        passes: Vec::new(),
        trace: Vec::new(),
        final_pretty: String::new(),
        final_ast: None,
        ir_result: None,
        rule_hits: BTreeMap::new(),
        stats: RunStats::default(),
    };
    serialize_run_report(&report)
}

fn utf8_error_validation_report(err: std::str::Utf8Error) -> String {
    let report = ValidationReport {
        ok: false,
        errors: vec![Diagnostic {
            stage: "wasm".to_owned(),
            message: format!("invalid UTF-8 in rules buffer: {err}"),
            line: 1,
            col: 1,
        }],
        rules: Vec::new(),
    };
    serialize_validation_report(&report)
}

// ============================================================================
// WASM `extern "C"` Memory & Execution ABI
// ============================================================================

/// Allocates a contiguous byte buffer of `len` bytes in linear memory.
///
/// For `len == 0`, returns a non-null dangling pointer that [`reduce_dealloc`] safely ignores.
#[unsafe(no_mangle)]
pub extern "C" fn reduce_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return NonNull::<u8>::dangling().as_ptr();
    }
    let layout = match Layout::from_size_align(len, 1) {
        Ok(layout) => layout,
        Err(_) => return ptr::null_mut(),
    };
    // SAFETY: `len > 0` and alignment is 1.
    let ptr = unsafe { alloc(layout) };
    if ptr.is_null() {
        handle_alloc_error(layout);
    }
    ptr
}

/// Frees a byte buffer previously allocated with [`reduce_alloc`].
///
/// # Safety
/// `ptr` must have been allocated by [`reduce_alloc`] with the exact same `len`
/// (unless `len == 0` or `ptr.is_null()`, which are no-ops) and must not be freed twice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reduce_dealloc(ptr: *mut u8, len: usize) {
    if len == 0 || ptr.is_null() {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 1) {
        // SAFETY: Caller guarantees `ptr` came from `reduce_alloc(len)` with align 1.
        unsafe { dealloc(ptr, layout) };
    }
}

/// Compiles `rules` and executes `expr`, returning a packed `(ptr << 32) | len`
/// pointing to a newly allocated UTF-8 JSON [`RunReport`] buffer.
///
/// The caller must release the returned buffer with [`reduce_free_result`].
///
/// # Safety
/// When `rules_len > 0`, `rules_ptr` must be valid for reads of `rules_len` bytes.
/// When `expr_len > 0`, `expr_ptr` must be valid for reads of `expr_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reduce_run(
    rules_ptr: *const u8,
    rules_len: usize,
    expr_ptr: *const u8,
    expr_len: usize,
    max_steps: u32,
) -> u64 {
    let rules_res = unsafe { read_utf8_input(rules_ptr, rules_len) };
    let expr_res = unsafe { read_utf8_input(expr_ptr, expr_len) };

    let json = match (rules_res, expr_res) {
        (Ok(rules_src), Ok(expr_src)) => run_reduce_json(rules_src, expr_src, max_steps),
        (Err(e), _) => utf8_error_run_report("rules", e),
        (_, Err(e)) => utf8_error_run_report("expr", e),
    };
    pack_utf8_result(&json)
}

/// Validates `rules`, returning a packed `(ptr << 32) | len` pointing to a newly
/// allocated UTF-8 JSON [`ValidationReport`] buffer.
///
/// The caller must release the returned buffer with [`reduce_free_result`].
///
/// # Safety
/// When `rules_len > 0`, `rules_ptr` must be valid for reads of `rules_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reduce_validate(rules_ptr: *const u8, rules_len: usize) -> u64 {
    let json = match unsafe { read_utf8_input(rules_ptr, rules_len) } {
        Ok(rules_src) => validate_rules_json(rules_src),
        Err(e) => utf8_error_validation_report(e),
    };
    pack_utf8_result(&json)
}

/// Returns a packed `(ptr << 32) | len` pointing to the UTF-8 version string (e.g. `"0.1.0"`).
///
/// The caller must release the returned buffer with [`reduce_free_result`].
#[unsafe(no_mangle)]
pub extern "C" fn reduce_version() -> u64 {
    pack_utf8_result(version_string())
}

/// Releases a packed `(ptr << 32) | len` buffer returned by [`reduce_run`],
/// [`reduce_validate`], or [`reduce_version`].
#[unsafe(no_mangle)]
pub extern "C" fn reduce_free_result(packed: u64) {
    let ptr = (packed >> 32) as usize as *mut u8;
    let len = (packed & 0xFFFF_FFFF) as usize;
    // SAFETY: `packed` was created by `pack_utf8_result` via `reduce_alloc(len)`.
    unsafe { reduce_dealloc(ptr, len) };
}

/// Reads an input UTF-8 slice from raw FFI pointer + length without dereferencing on `len == 0`.
unsafe fn read_utf8_input<'a>(
    ptr: *const u8,
    len: usize,
) -> Result<&'a str, std::str::Utf8Error> {
    if len == 0 || ptr.is_null() {
        return Ok("");
    }
    // SAFETY: Caller guarantees `[ptr, ptr + len)` is readable for the duration of the FFI call.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes)
}

/// Allocates a linear-memory copy of `text` and packs `((ptr as u64) << 32) | (len as u64)`.
fn pack_utf8_result(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let ptr = reduce_alloc(len);
    if len > 0 {
        // SAFETY: `ptr` points to freshly allocated `len` bytes that cannot overlap `bytes`.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, len);
        }
    }
    let ptr_bits = (ptr as usize as u32) as u64;
    let len_bits = (len as u32) as u64;
    (ptr_bits << 32) | len_bits
}

// ============================================================================
// Native Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE_01: &str = include_str!("../../../examples/01_overloaded_add.rd");
    const EXAMPLE_02: &str = include_str!("../../../examples/02_split_head_inject.rd");
    const EXAMPLE_03: &str = include_str!("../../../examples/03_maxinum_lazy.rd");
    const EXAMPLE_04: &str = include_str!("../../../examples/04_custom_mixfix.rd");

    #[test]
    fn version_matches_cargo_pkg() {
        assert_eq!(version_string(), "0.1.0");
    }

    #[test]
    fn alloc_and_dealloc_roundtrip() {
        let zero_ptr = reduce_alloc(0);
        assert!(!zero_ptr.is_null());
        unsafe { reduce_dealloc(zero_ptr, 0) };

        let len = 64;
        let ptr = reduce_alloc(len);
        assert!(!ptr.is_null());
        unsafe {
            ptr::write_bytes(ptr, 0xAB, len);
            let slice = std::slice::from_raw_parts(ptr, len);
            assert!(slice.iter().all(|&b| b == 0xAB));
            reduce_dealloc(ptr, len);
        }
    }

    #[test]
    fn run_reduce_json_all_four_examples() {
        let j1 = run_reduce_json(EXAMPLE_01, "1 + 2 + 3", 2048);
        let v1: serde_json::Value = serde_json::from_str(&j1).expect("valid JSON");
        assert_eq!(v1["ok"], true);
        assert_eq!(v1["status"], "converged");
        assert_eq!(v1["final_pretty"], "iadd(1, iadd(2, 3))");
        assert_eq!(v1["ir_result"]["ok"], true);
        assert_eq!(v1["ir_result"]["value"], "6");
        assert_eq!(v1["ir_result"]["type_tag"], "Int");
        assert!(v1["trace"].as_array().is_some_and(|t| !t.is_empty()));

        let j2 = run_reduce_json(
            EXAMPLE_02,
            "split_head [10, 20, 30] -> a:b (a + Len(b))",
            2048,
        );
        let v2: serde_json::Value = serde_json::from_str(&j2).expect("valid JSON");
        assert_eq!(v2["ok"], true);
        assert_eq!(v2["ir_result"]["value"], "12");
        assert_eq!(v2["ir_result"]["type_tag"], "Int");

        let j3 = run_reduce_json(EXAMPLE_03, "maxinum([3, 9, 2, 7])", 2048);
        let v3: serde_json::Value = serde_json::from_str(&j3).expect("valid JSON");
        assert_eq!(v3["ok"], true);
        assert_eq!(v3["ir_result"]["value"], "9");
        assert_eq!(v3["ir_result"]["type_tag"], "Int");

        let j4 = run_reduce_json(EXAMPLE_04, "1 < 2 ? 10 + 20 : 99", 0);
        let v4: serde_json::Value = serde_json::from_str(&j4).expect("valid JSON");
        assert_eq!(v4["ok"], true);
        assert_eq!(v4["final_pretty"], "select(ilt(1, 2), iadd(10, 20), 99)");
        assert_eq!(v4["ir_result"]["value"], "30");
        assert_eq!(v4["ir_result"]["type_tag"], "Int");
    }

    #[test]
    fn validate_rules_json_valid_and_invalid() {
        let valid = validate_rules_json(EXAMPLE_01);
        let parsed: serde_json::Value = serde_json::from_str(&valid).expect("valid JSON");
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["rules"].as_array().map(Vec::len), Some(3));

        let invalid = validate_rules_json("@syntax\nthis is not valid rule syntax ???");
        let err_val: serde_json::Value = serde_json::from_str(&invalid).expect("valid JSON");
        assert_eq!(err_val["ok"], false);
        assert!(err_val["errors"].as_array().is_some_and(|e| !e.is_empty()));
    }
}
