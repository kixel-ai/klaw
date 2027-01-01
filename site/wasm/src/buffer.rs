//! How bytes cross between WASM and its host: as a `u64` holding a pointer and a length.

#![allow(unsafe_code, reason = "reclaims leaked boxed slices by pointer and length")]

/// Pack a WASM pointer and a length, the pointer in the high half.
pub fn pack(ptr: u32, len: u32) -> u64 {
	u64::from(ptr) << 32 | u64::from(len)
}

/// Undo [`pack`].
pub fn unpack(packed: u64) -> (u32, u32) {
	((packed >> 32) as u32, packed as u32)
}

/// Give up `bytes` to a caller, which must return them to [`reclaim`] with the same length.
pub fn leak(bytes: Vec<u8>) -> (*mut u8, usize) {
	let bytes = Box::leak(bytes.into_boxed_slice());
	(bytes.as_mut_ptr(), bytes.len())
}

/// Take back what [`leak`] gave up.
///
/// # Safety
///
/// `ptr` and `len` must be what one call of [`leak`] returned, not reclaimed since, and no other
/// reference to the bytes may be used again.
pub unsafe fn reclaim(ptr: *mut u8, len: usize) -> Vec<u8> {
	// SAFETY: by this function's contract the pointer and length are of a boxed slice that was
	// leaked, which nothing else owns.
	unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) }.into_vec()
}

#[cfg(test)]
mod test;
