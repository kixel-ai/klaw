mod abp;
mod grid;
mod legacy;
mod send_credit;

use std::num::NonZeroUsize;
use std::time::Instant;

use grid::Grid;
use klaw::{Fair, Fairness, Property};
use legacy::{Explore, Legacy, Machine};
use moq_net::matching_spans::{self, Spans};
use send_credit::world::{Action, World, configs};

impl<const S: usize, const G: usize> Fair for Legacy<World<S, G>> {
	type Class = ();

	fn fairness(&self, _: &Action, _: &Self, out: &mut Vec<Fairness>) {
		// SendCredit.tla promises WF_vars(System), one class for the whole disjunction.
		out.push(Fairness::Weak(()));
	}
}

fn credit<const S: usize, const G: usize>(run: Run, world: World<S, G>) {
	let quiet = |Legacy(world): &Legacy<World<S, G>>| {
		let mut actions = Vec::new();
		world.events(&mut actions);
		!actions.into_iter().any(|action| {
			let mut next = *world;
			next.step(action, &mut Vec::new()).is_ok()
		})
	};
	measure(run, Legacy(world), &[Property::eventually("Quiet", quiet)]);
}

fn abp<const N: usize, const C: usize>(run: Run) {
	measure(run, abp::Abp::<N, C>::new(), &[abp::progress()]);
}

/// The same check with three more properties, each true everywhere, so any more time it takes
/// is what klaw spends a property.
fn abp_settles<const N: usize, const C: usize>(run: Run) {
	let settles = ["A", "B", "C"].map(|name| Property::settles(name, |_| true));
	let properties: Vec<_> = [abp::progress()].into_iter().chain(settles).collect();
	measure(run, abp::Abp::<N, C>::new(), &properties);
}

fn grid<const X: u16, const Y: u16, const Z: u16>(run: Run) {
	measure(run, Grid::<X, Y, Z>::new(), &grid::properties());
}

fn spans(run: Run) {
	// A bounded history can take only finitely many accepted calls, then stutters.
	let property = Property::steps_settle("CallsStop", |_, _| false);
	measure(run, matching_spans::Legacy(Spans::new(4, false)), &[property]);
}

/// Which checker runs, and whether it matches states exactly.
#[derive(Clone, Copy)]
struct Run {
	search: Search,
	exact: bool,
}

#[derive(Clone, Copy)]
enum Search {
	Check,
	/// On this many threads if given.
	Live(Option<NonZeroUsize>),
	/// `check` on this many threads.
	Threads(NonZeroUsize),
	/// A search that builds a trace, on this many threads if given.
	Traced(Traced, Option<NonZeroUsize>),
}

/// A search that builds a trace, at or near its end unless it finds none.
#[derive(Clone, Copy)]
enum Traced {
	/// `check` with a quiet state to cover, then read its witness.
	Cover,
	/// Find a quiet state.
	Find,
	/// Find what no state is.
	Exhaust,
	/// `check` with this many states, one too few.
	Bounded(usize),
}

/// Run a traced search on either kind of checker, returning its verdict and the trace's length.
macro_rules! traced {
	($checker:expr, $search:expr) => {
		match $search {
			Traced::Cover => {
				let report = $checker.cover_quiet("quiet", |_| true).check().unwrap();
				("covered", report.witness("quiet").unwrap().events.len())
			}
			Traced::Find => ("found", $checker.find_quiet(|_| true).unwrap().unwrap().events.len()),
			Traced::Exhaust => {
				assert!($checker.find(|_| false).unwrap().is_none());
				("none", 0)
			}
			Traced::Bounded(states) => {
				let Err(klaw::Error::Exceeded(exceeded)) = $checker.max_states(states).check() else {
					panic!("within {states} states");
				};
				("bounded", exceeded.trace.events.len())
			}
		}
	};
}

fn measure<M: Fair<Class: Send> + std::fmt::Debug + Send + Sync>(run: Run, model: M, properties: &[Property<'_, M>]) {
	let start = Instant::now();
	let checker = if run.exact {
		klaw::checker(model)
	} else {
		klaw::checker(model).fingerprint()
	};
	let klaw::Report { stats, .. } = match run.search {
		Search::Check => checker.check().unwrap(),
		Search::Live(None) => checker.live(properties).unwrap(),
		Search::Live(Some(n)) => checker.threads(n).live(properties).unwrap(),
		Search::Threads(n) => checker.threads(n).check().unwrap(),
		Search::Traced(search, threads) => {
			let (verdict, steps) = match threads {
				None => traced!(checker, search),
				Some(n) => traced!(checker.threads(n), search),
			};
			let seconds = start.elapsed().as_secs_f64();
			println!(
				"{verdict},0,{steps},{},{seconds:.9},{}",
				std::mem::size_of::<M>(),
				peak_rss()
			);
			return;
		}
	};
	let seconds = start.elapsed().as_secs_f64();
	let peak = peak_rss();
	println!(
		"pass,{},{},{},{seconds:.9},{peak}",
		stats.distinct,
		stats.generated,
		std::mem::size_of::<M>()
	);
}
#[cfg(target_os = "linux")]
fn peak_rss() -> usize {
	// VmHWM tracks this address space since exec, excluding the launcher.
	let status = std::fs::read_to_string("/proc/self/status").expect("read process status");
	let kib = status
		.lines()
		.find_map(|line| line.strip_prefix("VmHWM:"))
		.and_then(|value| value.trim().strip_suffix(" kB"))
		.expect("process status contains VmHWM in KiB");
	kib.trim().parse::<usize>().expect("valid VmHWM") * 1024
}
#[cfg(windows)]
fn peak_rss() -> usize {
	use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
	use windows_sys::Win32::System::Threading::GetCurrentProcess;

	let mut counters = PROCESS_MEMORY_COUNTERS::default();
	let size = std::mem::size_of_val(&counters) as u32;
	// SAFETY: The pseudo-handle names this process, and the buffer holds the documented structure.
	let success = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
	assert_ne!(success, 0, "{}", std::io::Error::last_os_error());
	counters.PeakWorkingSetSize
}

/// The alternating bit protocol's links, and each channel's capacity.
const LINKS: usize = 2;
const CAPACITY: usize = 4;

fn main() {
	let args: Vec<_> = std::env::args().skip(1).collect();
	let [case, checker, matching, states @ ..] = args.as_slice() else {
		panic!("expected: <case> <check|live[-N]|threads-N|[cover|find|exhaust|bounded][-N]> <128|exact> [<states>]");
	};
	let (name, threads) = match checker.split_once('-') {
		Some((name, n)) => (name, Some(n.parse().expect("a number of threads"))),
		None => (checker.as_str(), None),
	};
	let search = match (name, threads) {
		("check", None) => Search::Check,
		("live", n) => Search::Live(n),
		("threads", Some(n)) => Search::Threads(n),
		("cover", n) => Search::Traced(Traced::Cover, n),
		("find", n) => Search::Traced(Traced::Find, n),
		("exhaust", n) => Search::Traced(Traced::Exhaust, n),
		("bounded", n) => {
			let states: usize = states.first().expect("the model's states").parse().expect("a number");
			Search::Traced(Traced::Bounded(states - 1), n)
		}
		_ => panic!("unknown checker {checker}"),
	};
	let exact = match matching.as_str() {
		"128" => false,
		"exact" => true,
		_ => panic!("unknown matching {matching}"),
	};
	let run = Run { search, exact };
	match case.as_str() {
		"spans" => spans(run),
		"abp" => abp::<LINKS, CAPACITY>(run),
		"abp-settles" => abp_settles::<LINKS, CAPACITY>(run),
		"grid" => grid::<99, 99, 99>(run),
		"grid-wide" => grid::<199, 199, 199>(run),
		"grid-deep" => grid::<19, 19, 599>(run),
		"credit-live" => credit(run, configs::live(None)),
		"credit-streams" => credit(run, configs::streams(None)),
		"credit-four" => credit::<_, 4>(run, World::new(configs::streams(None).session.shape, [None, None])),
		_ => panic!("unknown case {case}"),
	}
}
