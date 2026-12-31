mod abp;
mod async_sem;
#[expect(dead_code, reason = "configs and regressions only its tests check")]
mod send_credit;

use std::fmt::Debug;
use std::hash::Hash;
use std::time::Instant;

use klaw::{Fair, Machine, Property};
use send_credit::world::{self, Action, World, configs};
use stateright::{Checker as _, Model};

/// One step outside klaw, by the code klaw steps, panicking if it breaks a rule.
trait Next: Machine {
	fn next(&self, event: Self::Event) -> Option<Self>;
}

impl<const S: usize, const G: usize> Next for World<S, G> {
	fn next(&self, action: Action) -> Option<Self> {
		let mut next = None;
		self.take(action, || next.insert(*self)).ok()?;
		let next = next.expect("an accepted action steps");
		self.transition(&action, &next).expect("transition rule violated");
		Some(next)
	}
}

impl<const N: usize, const C: usize> Next for abp::Abp<N, C> {
	fn next(&self, event: abp::Event) -> Option<Self> {
		let mut next = None;
		self.take(event, || next.insert(self.clone()))
			.ok()?
			.expect("step rule violated");
		next
	}
}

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

fn measure_klaw<M: Fair<Class: Send> + Debug + Send + Sync>(mode: &str, model: M, property: Property<'_, M>) {
	let start = Instant::now();
	let checker = klaw::checker(model);
	// Not `threads(1)`, which runs the parallel search on one thread.
	let eight = 8;
	let report = match mode {
		"klaw-exact-1" => checker.check(),
		"klaw-exact-8" => checker.threads(eight).check(),
		"klaw-check-1" => checker.fingerprint().assume_sound().check(),
		"klaw-check-8" => checker.fingerprint().assume_sound().threads(eight).check(),
		"klaw-exact-live-1" => checker.property(property).live(),
		"klaw-exact-live-8" => checker.threads(eight).property(property).live(),
		"klaw-live-1" => checker.fingerprint().assume_sound().property(property).live(),
		"klaw-live-8" => checker
			.fingerprint()
			.assume_sound()
			.threads(eight)
			.property(property)
			.live(),
		_ => panic!("unknown klaw mode {mode}"),
	}
	.unwrap();
	finish(start, report.stats.distinct);
}

/// Print how long since `start` the search that visited `distinct` states took, and its peak memory.
fn finish(start: Instant, distinct: usize) {
	let seconds = start.elapsed().as_secs_f64();
	let (peak, own) = peak_rss();
	println!("pass,{distinct},{seconds:.9},{peak},{own}");
}

fn measure_stateright<M>(threads: usize, model: M)
where
	M: Next + Debug + Send + Sync + 'static,
	M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static,
{
	let start = Instant::now();
	let checker = StaterightAdapter(model).checker().threads(threads).spawn_bfs().join();
	checker.assert_properties();
	finish(start, checker.unique_state_count());
}

fn run<M: Next + Fair<Class: Send> + Debug + Send + Sync + 'static>(tool: &str, model: M, property: Property<'_, M>)
where
	M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static,
{
	match tool {
		"stateright-1" => measure_stateright(1, model),
		"stateright-8" => measure_stateright(8, model),
		mode => measure_klaw(mode, model, property),
	}
}

/// Scaling uses the parallel search even for the one-thread baseline.
fn measure_scaling(matching: &str, threads: usize) {
	let model = configs::four_groups();
	let inline_bytes = std::mem::size_of_val(&model);
	let start = Instant::now();
	let checker = klaw::checker(model).threads(threads);
	let stats = match matching {
		"exact" => checker.check(),
		"128" => checker.fingerprint().assume_sound().check(),
		_ => panic!("unknown matching strategy {matching}"),
	}
	.unwrap()
	.stats;
	let seconds = start.elapsed().as_secs_f64();
	println!(
		"pass,{},{},{inline_bytes},{seconds:.9},{}",
		stats.distinct,
		stats.generated,
		peak_rss().0
	);
}

fn run_async_sem(tool: &str) {
	assert_eq!(tool, "klaw-history-1", "only klaw's histories poll futures");
	let start = Instant::now();
	// One check is too short to time.
	let checks = (0..1_000).map(|_| {
		let histories = klaw::history(async_sem::Model).max_depth(async_sem::DEPTH);
		histories.check().unwrap().stats.distinct
	});
	finish(start, checks.sum());
}

#[cfg(target_os = "linux")]
/// Peak RSS, and that less the resident pages of the executable and its libraries.
///
/// Identical copies of a binary can map over 1 MiB more or less of it, depending on how the kernel
/// cached the file. That is most of a small case's RSS, so only the second number can be gated.
fn peak_rss() -> (usize, usize) {
	let status = std::fs::read_to_string("/proc/self/status").expect("read process status");
	let bytes = |name: &str| {
		let kib = status
			.lines()
			.find_map(|line| line.strip_prefix(name))
			.and_then(|value| value.trim().strip_suffix(" kB"))
			.unwrap_or_else(|| panic!("process status lacks {name} in KiB"));
		kib.trim().parse::<usize>().expect("valid KiB") * 1024
	};
	let peak = bytes("VmHWM:");
	let own = peak
		.checked_sub(bytes("RssFile:"))
		.expect("peak RSS covers mapped files");
	(peak, own)
}

fn main() {
	let args: Vec<_> = std::env::args().skip(1).collect();
	if let [flag, matching, threads] = args.as_slice()
		&& flag == "--scaling"
	{
		return measure_scaling(matching, threads.parse().unwrap());
	}
	let [case, tool] = args.as_slice() else {
		panic!("expected: <case> <tool> or --scaling <matching> <threads>");
	};
	match case.as_str() {
		"credit-live" => run(tool, configs::live(None), world::quiets()),
		"credit-streams" => run(tool, configs::streams(None), world::quiets()),
		"credit-four" => run(tool, configs::four_groups(), world::quiets()),
		"abp" => run(tool, abp::Abp::<2, 4>::new(), abp::progress()),
		"async-sem" => run_async_sem(tool),
		_ => panic!("unknown case {case}"),
	}
}
