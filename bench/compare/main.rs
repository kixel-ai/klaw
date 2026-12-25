mod abp;
mod send_credit;

use std::fmt::Debug;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::time::Instant;

use klaw::{Explore, Fair, Fairness, Machine, Property};
use send_credit::world::{Action, World, configs};
use stateright::{Checker as _, Model};

impl<const S: usize, const G: usize> Fair for World<S, G> {
	type Class = ();

	fn fairness(&self, _: &Action) -> Fairness {
		// SendCredit.tla promises WF_vars(System), one class for the whole disjunction.
		Fairness::Weak(())
	}
}

/// Adapts any `klaw::Explore` machine to `stateright::Model` with identical states, transitions,
/// invariant checks, and transition checks.
struct StaterightAdapter<M>(M);

impl<M> Model for StaterightAdapter<M>
where
	M: Explore + Debug + Send + Sync + 'static,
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
		let mut next = last_state.clone();
		let mut out = Vec::new();
		next.step(action.clone(), &mut out).ok()?;
		last_state
			.transition(&action, &next, &out)
			.expect("transition rule violated");
		Some(next)
	}

	fn properties(&self) -> Vec<stateright::Property<Self>> {
		vec![stateright::Property::always("invariant", |_, state: &M| {
			state.invariant().is_ok()
		})]
	}
}

fn measure_klaw<M: Fair + Debug + Send + Sync>(mode: &str, model: M, property: Property<'_, M>) {
	let start = Instant::now();
	let report = match mode {
		"klaw-check-1" => klaw::checker(model).fingerprint().check().unwrap(),
		"klaw-check-8" => klaw::checker(model)
			.fingerprint()
			.threads(NonZeroUsize::new(8).unwrap())
			.check()
			.unwrap(),
		"klaw-exact-1" => klaw::checker(model).check().unwrap(),
		"klaw-exact-8" => klaw::checker(model)
			.threads(NonZeroUsize::new(8).unwrap())
			.check()
			.unwrap(),
		"klaw-live-1" => klaw::checker(model).fingerprint().live(&[property]).unwrap(),
		_ => panic!("unknown klaw mode {mode}"),
	};
	let seconds = start.elapsed().as_secs_f64();
	let peak = peak_rss();
	println!("pass,{},{seconds:.9},{peak}", report.stats.distinct);
}

fn measure_stateright<M>(threads: usize, model: M)
where
	M: Explore + Debug + Send + Sync + 'static,
	M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static,
{
	let start = Instant::now();
	let checker = StaterightAdapter(model).checker().threads(threads).spawn_bfs().join();
	checker.assert_properties();
	let distinct = checker.unique_state_count();
	let seconds = start.elapsed().as_secs_f64();
	let peak = peak_rss();
	println!("pass,{distinct},{seconds:.9},{peak}");
}

fn run_credit<const S: usize, const G: usize>(tool: &str, world: World<S, G>) {
	let quiet = |world: &World<S, G>| {
		let mut actions = Vec::new();
		world.events(&mut actions);
		!actions.into_iter().any(|action| {
			let mut next = *world;
			next.step(action, &mut Vec::new()).is_ok()
		})
	};
	match tool {
		"stateright-1" => measure_stateright(1, world),
		"stateright-8" => measure_stateright(8, world),
		other => measure_klaw(other, world, Property::eventually("Quiet", quiet)),
	}
}

fn run_abp(tool: &str) {
	let model = abp::Abp::<2, 4>::new();
	match tool {
		"stateright-1" => measure_stateright(1, model),
		"stateright-8" => measure_stateright(8, model),
		other => measure_klaw(other, model, abp::progress()),
	}
}

#[cfg(target_os = "linux")]
fn peak_rss() -> usize {
	let status = std::fs::read_to_string("/proc/self/status").expect("read process status");
	let kib = status
		.lines()
		.find_map(|line| line.strip_prefix("VmHWM:"))
		.and_then(|value| value.trim().strip_suffix(" kB"))
		.expect("process status contains VmHWM in KiB");
	kib.trim().parse::<usize>().expect("valid VmHWM") * 1024
}

fn main() {
	let args: Vec<_> = std::env::args().skip(1).collect();
	let [case, tool] = args.as_slice() else {
		panic!("expected: <case> <tool>");
	};
	match case.as_str() {
		"credit-live" => run_credit(tool, configs::live(None)),
		"credit-streams" => run_credit(tool, configs::streams(None)),
		"credit-four" => run_credit::<2, 4>(tool, World::new(configs::streams(None).session.shape, [None, None])),
		"abp" => run_abp(tool),
		_ => panic!("unknown case {case}"),
	}
}
