use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use super::crew::Bell;
use super::{Pass, active};
use crate::coverage::Offer;
use crate::matching::{Canonical, Exact, Matching, Wide};
use crate::{Bounds, Check, Disabled, Identity, Machine, Parallel, Run, Stats, Step, Symmetry, checker};

/// A random graph of `nodes` nodes, each stepping to `degree` others, with some steps refused.
/// The state is on the heap, so a state reused wrongly shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Web {
	at: Vec<u32>,
	nodes: u32,
	degree: u32,
	/// Breaks the invariant, if a node.
	broken: u32,
}

impl Web {
	fn new(nodes: u32, degree: u32) -> Self {
		Self {
			at: vec![0],
			nodes,
			degree,
			broken: u32::MAX,
		}
	}
}

impl Machine for Web {
	type Event = u32;

	fn step(&self, event: u32, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let mixed = (u64::from(self.at[0]) << 32 | u64::from(event)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
		if mixed >> 61 == 0 {
			return Err(Disabled);
		}
		cx.mutate().at[0] = (mixed >> 29) as u32 % self.nodes;
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.at[0] == self.broken {
			Err("Broken")
		} else {
			Ok(())
		}
	}

	fn events(&self, out: &mut Vec<u32>) {
		out.extend(0..self.degree);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

fn workers(threads: usize) -> Parallel {
	Parallel {
		threads: NonZeroUsize::new(threads).unwrap(),
		spread: 1,
	}
}

fn run<C, K>(init: &Web, bounds: Bounds, canonical: &C, threads: usize) -> Result<Stats, usize>
where
	C: Canonical<Web> + Sync,
	C::Key: Send,
	K: Matching<C::Key>,
	K::Small: Send,
	K::Shard: Send,
{
	let run = Run {
		init,
		bounds,
		canonical,
		mode: Check,
	};
	match run.pass::<K>(workers(threads), &|_, _| {}, || true) {
		Pass::Done(stats) => Ok(stats),
		Pass::Stopped(stop) => {
			assert!(stop.panic.is_none(), "a thread panicked");
			Err(stop.level)
		}
	}
}

/// Levels wide enough to fill bins for every thread, dealt to a changing number of them, by
/// fingerprint and exactly, by state and by canonical key: the counts are the one-thread
/// search's, and a bound or a broken rule stops the pass at the level that reaches it.
#[test]
fn counts_match_one_thread_with_full_bins() {
	for (nodes, degree) in [(30, 2), (3_000, 3), (20_000, 12)] {
		let web = Web::new(nodes, degree);
		let one = checker(web.clone()).check().unwrap().stats;
		let key = Symmetry(|web: &Web| web.at.clone());
		for threads in [1, 2, 7, 16] {
			let all = |bounds, web: &Web| {
				let results = [
					run::<_, Wide>(web, bounds, &Identity, threads),
					run::<_, Exact>(web, bounds, &Identity, threads),
					run::<_, Wide>(web, bounds, &key, threads),
					run::<_, Exact>(web, bounds, &key, threads),
				];
				for result in &results {
					assert_eq!(result, &results[0], "{nodes} nodes on {threads} threads, {bounds:?}");
				}
				results[0]
			};
			let bounds = |states, depth| Bounds {
				states,
				depth,
				replay: None,
			};
			let many = all(bounds(None, None), &web).unwrap();
			assert_eq!(
				Stats {
					queue: one.queue,
					..many
				},
				one
			);
			assert_eq!(all(bounds(Some(one.distinct), Some(one.depth)), &web), Ok(many));
			assert_eq!(all(bounds(Some(one.distinct - 1), None), &web), Err(one.depth - 1));
			assert_eq!(all(bounds(None, Some(one.depth - 1)), &web), Err(one.depth - 1));
			let broken = Web {
				broken: 0,
				..web.clone()
			};
			assert_eq!(all(bounds(None, None), &broken), Err(0));
		}
	}
}

/// The threads that expand the first wide level expand the rest.
#[test]
fn threads_stay_for_the_whole_pass() {
	let web = Web::new(3_000, 3);
	let seen = Mutex::new(HashSet::new());
	let levels = AtomicUsize::new(0);
	let goal = |_: &Offer<'_, Web>, depth| {
		seen.lock().unwrap().insert(thread::current().id());
		levels.fetch_max(depth, Ordering::Relaxed);
	};
	let run = Run {
		init: &web,
		bounds: Bounds::default(),
		canonical: &Identity,
		mode: Check,
	};
	let pass = run.pass::<Wide>(workers(4), &goal, || false);
	assert!(matches!(pass, Pass::Done(_)));
	assert!(levels.into_inner() > 4);
	assert!(seen.into_inner().unwrap().len() <= 4);
}

#[test]
fn threads_grow_with_the_level() {
	// One for each `spread` states up to 16, then with the root of the level.
	for (len, expected) in [
		(1, 1),
		(255, 1),
		(256, 2),
		(2_048, 16),
		(8_192, 32),
		(32_768, 64),
		(1 << 30, 64),
	] {
		assert_eq!(active(len, 128, 64), expected, "{len}");
	}
	assert_eq!(active(1 << 30, 128, 3), 3);
	assert_eq!(active(usize::MAX, 1, 1024), 1024);
}

/// Two threads take turns, each ringing the other once, so a ring lost to a thread about to
/// park would leave both waiting.
#[test]
fn a_ring_is_never_lost() {
	const TURNS: usize = if cfg!(miri) { 20 } else { 20_000 };
	let turn = AtomicUsize::new(0);
	let bells = [Bell::default(), Bell::default()];
	thread::scope(|scope| {
		for me in 0..2 {
			let (turn, bells) = (&turn, &bells);
			scope.spawn(move || {
				for i in (me..TURNS).step_by(2) {
					bells[me].wait(|| turn.load(Ordering::Acquire) == i);
					turn.store(i + 1, Ordering::Release);
					bells[1 - me].ring();
				}
			});
		}
	});
	assert_eq!(turn.into_inner(), TURNS);
}
