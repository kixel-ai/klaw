//! `MODELS` distinct models, each compiling its own searches, as a crate testing several does.
//! `main` times one of them, so more models cost compile time and binary size, not run time.

use std::num::NonZeroUsize;
use std::time::Instant;

use klaw::{Disabled, Explore, Fair, Fairness, Machine, Property, checker};

/// Three counters, each stepping up to `SIDE - 1`, so `SIDE^3` distinct states.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Grid<const TAG: usize>([u16; 3]);

const SIDE: u16 = 40;

impl<const TAG: usize> Machine for Grid<TAG> {
	type Event = usize;
	type Output = ();

	fn step(&mut self, counter: usize, _: &mut Vec<()>) -> Result<(), Disabled> {
		if self.0[counter] + 1 >= SIDE {
			return Err(Disabled);
		}
		self.0[counter] += 1;
		Ok(())
	}
}

impl<const TAG: usize> Explore for Grid<TAG> {
	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..3);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl<const TAG: usize> Fair for Grid<TAG> {
	type Class = ();

	fn fairness(&self, _: &usize) -> Fairness {
		Fairness::Weak(())
	}
}

/// The states `mode` visits.
fn search<const TAG: usize>(mode: &str) -> usize {
	let grid = checker(Grid::<TAG>([0; 3])).fingerprint();
	let report = match mode {
		"check" => grid.check(),
		"threads" => grid.threads(NonZeroUsize::new(2).expect("nonzero")).check(),
		"live" => grid.live(&[Property::settles("Any", |_| true)]),
		mode => panic!("unknown mode {mode}"),
	};
	report.expect("passes").stats.distinct
}

fn main() {
	let mode = std::env::args().nth(1).expect("a mode");
	let time = (0..3)
		.map(|_| {
			let start = Instant::now();
			assert_eq!(SEARCHES[0](&mode), usize::from(SIDE).pow(3));
			start.elapsed()
		})
		.min()
		.expect("a run");
	println!("{}", time.as_secs_f64());
}
