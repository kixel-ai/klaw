//! One-thread safety searches: many tiny ones, where setting up the visited set dominates, one
//! large grid, where its growth does, or one of 512-byte states, where hashing them does.

use std::time::{Duration, Instant};

use klaw::{Disabled, Explore, Machine, checker};

/// Three counters, each stepping up to `side - 1`, so `side^3` distinct states, and `PAD` bytes
/// that never change.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Grid<const PAD: usize>([u16; 3], u16, [u8; PAD]);

impl<const PAD: usize> Machine for Grid<PAD> {
	type Event = usize;
	type Output = ();

	fn step(&mut self, counter: usize, _: &mut Vec<()>) -> Result<(), Disabled> {
		if self.0[counter] + 1 >= self.1 {
			return Err(Disabled);
		}
		self.0[counter] += 1;
		Ok(())
	}
}

impl<const PAD: usize> Explore for Grid<PAD> {
	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..3);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

/// The fastest of 10 runs of `search`, each checked to visit `states`.
fn best(states: usize, search: impl Fn() -> usize) -> Duration {
	(0..10)
		.map(|_| {
			let start = Instant::now();
			assert_eq!(search(), states);
			start.elapsed()
		})
		.min()
		.expect("a run")
}

fn main() {
	let args: Vec<String> = std::env::args().collect();
	let side: u16 = args[2].parse().expect("a grid side");
	let states = usize::from(side).pow(3);
	let grid = || checker(Grid([0; 3], side, []));
	let time = match args[1].as_str() {
		// 20,000 searches per run.
		"tiny" => best(20_000 * states, || {
			(0..20_000)
				.map(|_| grid().fingerprint().check().expect("passes").stats.distinct)
				.sum()
		}),
		"wide" => best(states, || grid().fingerprint().check().expect("passes").stats.distinct),
		"exact" => best(states, || grid().check().expect("passes").stats.distinct),
		"large" => best(states, || {
			let large = checker(Grid([0; 3], side, [0; 504]));
			large.fingerprint().check().expect("passes").stats.distinct
		}),
		mode => panic!("unknown mode {mode}"),
	};
	println!("{}", time.as_secs_f64());
}
