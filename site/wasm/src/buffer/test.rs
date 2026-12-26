use super::*;

#[test]
fn packing_keeps_both_halves() {
	for (ptr, len) in [(0, 0), (1, 0), (8, 5), (0x8000_0000, 0xffff_ffff), (u32::MAX, 1)] {
		assert_eq!(unpack(pack(ptr, len)), (ptr, len));
	}
	// `site/worker.js` reads the pointer from the high half.
	assert_eq!(pack(0x1234, 0x56), 0x0000_1234_0000_0056);
}

#[test]
fn leaked_bytes_come_back() {
	for text in ["", "model=moq", "→ UTF-8"] {
		// Spare capacity, which the length alone could not give back.
		let mut bytes = Vec::with_capacity(100);
		bytes.extend_from_slice(text.as_bytes());
		let (ptr, len) = leak(bytes);
		assert_eq!(len, text.len());
		// SAFETY: just leaked, and read only before it is reclaimed.
		assert_eq!(unsafe { std::slice::from_raw_parts(ptr, len) }, text.as_bytes());
		// SAFETY: just leaked, and reclaimed once.
		assert_eq!(unsafe { reclaim(ptr, len) }, text.as_bytes());
	}
}
