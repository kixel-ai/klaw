//! One-thread safety searches: many tiny ones, where setting up the visited set dominates, or
//! one large grid, where its growth does.

use std::time::{Duration, Instant};

use klaw::{Disabled, Explore, Machine, checker};

/// Three counters, each stepping up to `side - 1`, so `side^3` distinct states.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Grid([u16; 3], u16);

impl Machine for Grid {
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

impl Explore for Grid {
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
	let grid = || checker(Grid([0; 3], side));
	let time = match args[1].as_str() {
		// 20,000 searches per run.
		"tiny" => best(20_000 * states, || {
			(0..20_000)
				.map(|_| grid().fingerprint().check().expect("passes").distinct)
				.sum()
		}),
		"wide" => best(states, || grid().fingerprint().check().expect("passes").distinct),
		"exact" => best(states, || grid().check().expect("passes").distinct),
		mode => panic!("unknown mode {mode}"),
	};
	println!("{}", time.as_secs_f64());
}
