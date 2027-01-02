//! The translator uses crate::mir, crate::rt and crate::simd internally.
#![allow(unsafe_code, reason = "Only the unmodified mir2rs output belongs here")]
#![expect(
	clippy::allow_attributes_without_reason,
	reason = "mir2rs emits lint attributes without reasons"
)]

pub(super) mod api;
pub(super) mod mir;
#[allow(
	dead_code,
	improper_ctypes_definitions,
	unused_imports,
	unused_macros,
	reason = "Shared mir2rs runtime"
)]
pub(super) mod rt;
#[allow(dead_code, unused_unsafe, reason = "Shared mir2rs SIMD implementations")]
pub(super) mod simd;
