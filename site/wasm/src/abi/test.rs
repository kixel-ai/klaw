//! What `site/worker.js` does, on a 32-bit host that knows a buffer only by its packed integers.

use super::*;

#[unsafe(no_mangle)]
extern "C" fn klaw_now_ms() -> f64 {
	0.0
}

#[unsafe(no_mangle)]
extern "C" fn klaw_panic(message: *const u8, len: usize) {
	// SAFETY: the hook lends the message's own pointer and length during the call.
	let message = unsafe { std::slice::from_raw_parts(message, len) };
	eprintln!("{}", String::from_utf8_lossy(message));
}

/// Copy the text out of a packed buffer and give the buffer back.
fn take(packed: u64) -> String {
	let (ptr, len) = buffer::unpack(packed);
	let (ptr, len) = (std::ptr::with_exposed_provenance_mut::<u8>(ptr as usize), len as usize);
	// SAFETY: just returned by an export, and not freed yet.
	let text = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
	// SAFETY: as above, and freed once.
	unsafe { dealloc(ptr, len) };
	String::from_utf8(text).expect("JSON is UTF-8")
}

#[test]
fn a_host_reads_what_the_exports_return() {
	assert_eq!(take(list_models()), catalog::json());

	let request = "model=moq&variant=buggy";
	let ptr = alloc(request.len());
	// SAFETY: `alloc` made room for this many bytes, which nothing else refers to.
	unsafe { std::slice::from_raw_parts_mut(ptr, request.len()) }.copy_from_slice(request.as_bytes());
	// SAFETY: these are the bytes from `alloc`, given up here.
	let json = take(unsafe { run_model(ptr, request.len()) });
	assert_eq!(json, crate::run(request, || 0.0).unwrap());
}

#[test]
fn a_host_frees_what_it_allocates() {
	for len in [0, 1, 100] {
		let ptr = alloc(len);
		// SAFETY: just allocated at this length, zeroed.
		let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
		assert!(bytes.iter().all(|&byte| byte == 0));
		// SAFETY: just allocated at this length, and freed once.
		unsafe { dealloc(ptr, len) };
	}
}
