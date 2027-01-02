//! Entry point for deterministic peak live heap measurements via `PeakAlloc`.

#[global_allocator]
static ALLOCATOR: klaw_compare::runner::PeakAlloc = klaw_compare::runner::PeakAlloc;

fn main() {
	klaw_compare::runner::main_heap();
}
