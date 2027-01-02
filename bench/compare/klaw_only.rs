//! Entry point for uninstrumented klaw measurements (throughput and OS `VmHWM`).

fn main() {
	klaw_compare::runner::main_klaw();
}
