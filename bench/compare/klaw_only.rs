//! Entry point for measurements that have no competing checker.
mod abp;
mod async_sem;
pub mod runner;
#[expect(dead_code, reason = "configs and regressions only its tests check")]
mod send_credit;

struct KlawOnly;

impl runner::Rival for KlawOnly {
	#[expect(
		refining_impl_trait,
		reason = "a diverging body has no search type for rustc to infer"
	)]
	fn check<M>(&self, _: usize, _: M) -> (usize, ()) {
		panic!("Stateright requested from a klaw-only build")
	}
}

fn main() {
	runner::main(&KlawOnly);
}
