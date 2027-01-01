//! The graph's index limit, reached by numbering a state as if it were the first past it.

use super::super::*;
use crate::Bounds;
use crate::builder::{Identity, Quotient};
use crate::tests::{Boom, Chain, message};

/// A [`Recorder`], but numbering the third state as the first a graph may not hold.
struct Full<'p>(Recorder<'p, Chain, Liveness>);

impl Record<Chain> for Full<'_> {
	type Id = u32;

	fn visit(&mut self, print: Fingerprint, index: u32, at: &At) -> Result<u32, u32> {
		let new = self.0.visit(print, index, at)?;
		admit(if new == 2 { graph::MOST as u32 } else { new }, at);
		Ok(new)
	}

	fn seen(&self, print: Fingerprint) -> Option<u32> {
		self.0.seen(print)
	}

	fn expand(&mut self, state: &Chain, at: &At) {
		self.0.expand(state, at);
	}

	fn stutters(&self, state: &Chain, next: &Chain, to: &u32) -> bool {
		self.0.stutters(state, next, to)
	}

	fn step(&mut self, state: &Chain, event: &u8, next: &Chain, to: u32, at: &At) {
		self.0.step(state, event, next, to, at);
	}
}

/// What recording a [`Chain`] of three, whose property panics at node `bad`, panics with.
fn full(boom: Boom, bad: Option<u8>, canonical: &impl GraphCanonical<Chain>) -> String {
	let properties = [Property::eventually("end", move |chain: &Chain| {
		assert!(Some(chain.at) != bad, "property boom");
		chain.at == 2
	})];
	let run = Run {
		init: &Chain { at: 0, nodes: 3, boom },
		bounds: Bounds {
			states: None,
			depth: None,
			replay: None,
		},
		canonical,
		mode: Check,
	};
	let names = Names {
		goal: &|_| unreachable!("no goals"),
		property: &|i| &properties[i].name,
	};
	message(|| {
		let observe = None::<fn(&Offer<'_, Chain>, usize, u32, Option<&At>) -> bool>;
		let mut full = Full(Recorder::new(&properties));
		run.search(observe, names, &mut full, &mut Vec::new(), &mut Hook::default());
	})
}

#[test]
fn a_full_graph_blames_no_model_code() {
	assert_eq!(full(Boom::Never, None, &Identity), graph::OVERFLOW);
	assert_eq!(
		full(Boom::Never, None, &Quotient(|chain: &Chain| chain.at)),
		graph::OVERFLOW
	);
}

/// The search stops at the graph's own limit, before its index takes a key past it.
#[test]
fn a_search_stops_where_its_graph_is_full() {
	type Serial = Recorder<'static, Chain, Liveness>;
	assert_eq!(<Serial as Record<Chain>>::LIMIT, Some(u32::MAX - 1));
	assert_eq!(<Serial as Record<Chain>>::OVERFLOW, graph::OVERFLOW);
}

#[test]
fn a_panic_short_of_a_full_graph_still_blames_the_model() {
	for (boom, bad, expected) in [
		(
			Boom::Hash(2),
			None,
			"`Hash` or `Eq` panicked on 2 after events [1]: hash boom",
		),
		(
			Boom::Eq(1),
			None,
			"`Hash` or `Eq` panicked on 1 after events []: eq boom",
		),
		(
			Boom::Fairness(1),
			None,
			"`fairness` panicked on 1 after events []: fairness boom",
		),
		(
			Boom::Never,
			Some(1),
			"property \"end\" panicked after events [1]: property boom",
		),
	] {
		assert_eq!(full(boom, bad, &Identity), format!("klaw: {expected}"), "{boom:?}");
	}
	let key = Quotient(|chain: &Chain| {
		assert!(chain.at != 2, "key boom");
		chain.at
	});
	assert_eq!(
		full(Boom::Never, None, &key),
		"klaw: the quotient key panicked on 2 after events [1]: key boom"
	);
}
