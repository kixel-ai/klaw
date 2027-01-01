mod abp;
mod async_sem;
mod runner;
#[expect(dead_code, reason = "configs and regressions only its tests check")]
mod send_credit;

use std::fmt::Debug;
use std::hash::Hash;

use runner::{Next, Rival};
use stateright::{Checker as _, Model};

/// Adapts a machine to `stateright::Model` with identical states, transitions, invariant checks,
/// and step checks.
struct StaterightAdapter<M>(M);

impl<M> Model for StaterightAdapter<M>
where
	M: Next + Debug + Send + Sync + 'static,
	M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static,
{
	type State = M;
	type Action = M::Event;

	fn init_states(&self) -> Vec<Self::State> {
		vec![self.0.clone()]
	}

	fn actions(&self, state: &Self::State, actions: &mut Vec<Self::Action>) {
		state.events(actions);
	}

	fn next_state(&self, last_state: &Self::State, action: Self::Action) -> Option<Self::State> {
		last_state.next(action)
	}

	fn properties(&self) -> Vec<stateright::Property<Self>> {
		vec![stateright::Property::always("invariant", |_, state: &M| {
			state.invariant().is_ok()
		})]
	}
}

struct Stateright;

impl Rival for Stateright {
	fn check<M>(&self, threads: usize, model: M) -> (usize, impl Sized)
	where
		M: Next + Debug + Send + Sync + 'static,
		M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static,
	{
		let checker = StaterightAdapter(model).checker().threads(threads).spawn_bfs().join();
		checker.assert_properties();
		(checker.unique_state_count(), checker)
	}
}

fn main() {
	runner::main(&Stateright);
}
