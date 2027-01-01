//! What `site/worker.js` calls and provides: UTF-8 bytes in this module's memory, whose pointer
//! and length are [packed](buffer::pack) into one `u64`.
//!
//! The host writes a request into bytes from [`alloc`], and [`run_model`] takes them back. The
//! host copies what [`list_models`] or [`run_model`] returns, and gives it to [`dealloc`].

#![allow(
	unsafe_code,
	reason = "exports the WASM ABI and takes back the buffers it gave the host"
)]

use std::sync::Once;

use crate::{buffer, catalog};

#[link(wasm_import_module = "env")]
unsafe extern "C" {
	/// The time in milliseconds.
	safe fn klaw_now_ms() -> f64;

	/// Take the UTF-8 message of a panic, valid only during the call. A trap follows, after which
	/// nothing here may be called again.
	safe fn klaw_panic(message: *const u8, len: usize);
}

/// Tell the host of a panic, which otherwise shows only as a trap.
fn report_panics() {
	static HOOK: Once = Once::new();
	HOOK.call_once(|| {
		std::panic::set_hook(Box::new(|info| {
			let message = info.to_string();
			klaw_panic(message.as_ptr(), message.len());
		}));
	});
}

fn give(text: String) -> u64 {
	let (ptr, len) = buffer::leak(text.into_bytes());
	// WASM's pointers and lengths are 32 bits.
	buffer::pack(ptr as u32, len as u32)
}

/// Make room for `len` bytes, which [`run_model`] or [`dealloc`] frees.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
	buffer::leak(vec![0; len]).0
}

/// Free bytes from [`alloc`], [`list_models`], or [`run_model`].
///
/// # Safety
///
/// `ptr` and `len` must be what one of them gave, not freed since.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
	// SAFETY: every buffer given to the host was leaked by `buffer::leak` at its exact length, and
	// the host returns each once.
	drop(unsafe { buffer::reclaim(ptr, len) });
}

/// The models, as JSON.
#[unsafe(no_mangle)]
pub extern "C" fn list_models() -> u64 {
	report_panics();
	give(catalog::json())
}

/// Run a request, taking its bytes, and return the playground JSON.
///
/// # Safety
///
/// `ptr` and `len` must be bytes from [`alloc`], not freed since.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn run_model(ptr: *mut u8, len: usize) -> u64 {
	report_panics();
	// SAFETY: the host passes a buffer it had from `alloc` at this length, and gives it up here.
	let request = unsafe { buffer::reclaim(ptr, len) };
	let request = String::from_utf8(request).expect("a request is UTF-8");
	// The page builds requests from `list_models`, so a bad one is a bug to report as a panic is.
	give(crate::run(&request, klaw_now_ms).unwrap_or_else(|problem| panic!("bad request {request:?}: {problem}")))
}

#[cfg(test)]
mod test;
