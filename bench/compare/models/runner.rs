//! Times klaw, and a [`Rival`], on the comparison models.

use std::fmt::Debug;
use std::hash::Hash;
use std::time::Instant;

use klaw::{Fair, Machine, Property};

use crate::async_sem::keyed::{Keyed, Path, Progress, Record};
use crate::send_credit::world::{self, Action, World, configs};
use crate::{abp, async_sem};

/// One step outside klaw, by the code klaw steps, panicking if it breaks a rule.
pub trait Next: Machine {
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

/// The checker klaw is measured against. Only `main.rs` names it, so the merge queue builds the rest
/// of the runner without fetching it.
pub trait Rival {
	/// Check every state of `model` on `threads` threads, returning how many are distinct and the
	/// finished search, whose memory must not be freed while the clock runs.
	fn check<M>(&self, threads: usize, model: M) -> (usize, impl Sized)
	where
		M: Next + Debug + Send + Sync + 'static,
		M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static;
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

fn measure_rival<M>(rival: &impl Rival, threads: usize, model: M)
where
	M: Next + Debug + Send + Sync + 'static,
	M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static,
{
	let start = Instant::now();
	let (distinct, _search) = rival.check(threads, model);
	finish(start, distinct);
}

fn run<M: Next + Fair<Class: Send> + Debug + Send + Sync + 'static>(
	rival: &impl Rival,
	tool: &str,
	model: M,
	property: Property<'_, M>,
) where
	M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static,
{
	match tool {
		"stateright-1" => measure_rival(rival, 1, model),
		"stateright-8" => measure_rival(rival, 8, model),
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

/// Time a one-thread history search run `checks` times over, as one is too short to time.
fn measure_history(tool: &str, checks: usize, check: impl Fn() -> usize) {
	assert_eq!(tool, "klaw-history-1", "only klaw's histories poll futures");
	let start = Instant::now();
	finish(start, (0..checks).map(|_| check()).sum());
}

fn async_sem() -> usize {
	let histories = klaw::history(async_sem::Model).max_depth(async_sem::DEPTH);
	histories.check().unwrap().stats.distinct
}

/// Takes the key as sound, as the models' tests audit it.
fn async_sem_keyed<R: Record>() -> usize {
	let histories = klaw::history(Keyed::<R>::new()).max_depth(R::DEPTH).key(R::key);
	histories.assume_sound().check().unwrap().stats.distinct
}

/// Peak RSS, and that less the resident pages of the executable and its libraries.
///
/// Identical copies of a binary can map over 1 MiB more or less of it, depending on how the kernel
/// cached the file. That is most of a small case's RSS, so only the second number can be gated.
///
/// `run.py` refuses to measure outside Linux, which alone has `/proc/self/status`.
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

/// Measure what the command line names, taking Stateright's samples from `rival`.
pub fn main(rival: &impl Rival) {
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
		"credit-live" => run(rival, tool, configs::live(None), world::quiets()),
		"credit-streams" => run(rival, tool, configs::streams(None), world::quiets()),
		"credit-four" => run(rival, tool, configs::four_groups(), world::quiets()),
		"abp" => run(rival, tool, abp::Abp::<2, 4>::new(), abp::progress()),
		"async-sem" => measure_history(tool, 1_000, async_sem),
		"async-sem-keyed" => measure_history(tool, 1_000, async_sem_keyed::<Path>),
		"async-sem-merged" => measure_history(tool, 30, async_sem_keyed::<Progress<5>>),
		_ => panic!("unknown case {case}"),
	}
}
