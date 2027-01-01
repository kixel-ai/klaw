//! The graph's index limit, reached by numbering a state as if it were the first past it.

use std::collections::HashMap;

use super::super::recall::Recall;
use super::super::store::Index;
use super::super::*;
use crate::Bounds;
use crate::builder::{Identity, Quotient};
use crate::hash::Engine;
use crate::matching::{Canonical, Exact, Matching, Shards};
use crate::tests::{Boom, Chain, message};

/// [`Exact`], but numbering the third state as the first a graph may not hold.
struct Full;

impl<Q: Clone + Eq + Hash> Matching<Q> for Full {
	type Probe = u64;
	type Note = ();
	type Shard = <Exact as Matching<Q>>::Shard;

	fn probe(engine: Engine, key: &Q) -> u64 {
		Exact::probe(engine, key)
	}

	fn shard(probe: u64) -> u64 {
		<Exact as Matching<Q>>::shard(probe)
	}

	fn split(small: Self::Shard, shards: &mut Shards<Self::Shard>) {
		<Exact as Matching<Q>>::split(small, shards);
	}
}

impl<Q: Clone + Eq + Hash> Recall<Q> for Full {
	type Key = Q;
	type Tag = u32;
	type Kept = <Exact as Recall<Q>>::Kept;
	const SEARCHES: bool = false;

	fn number(index: &mut Index<Q, u32>, key: &Q, probe: u64) -> Result<u32, u32> {
		Exact::number(index, key, probe).map(|new| if new == 2 { graph::MOST as u32 } else { new })
	}

	fn number_of(index: &Index<Q, u32>, key: &Q, probe: u64) -> Option<u32> {
		Exact::number_of(index, key, probe)
	}

	fn matches(kept: &Q, key: &Q, probe: u64) -> bool {
		Exact::matches(kept, key, probe)
	}

	fn keep(index: Index<Q, u32>) -> Self::Kept {
		<Exact as Recall<Q>>::keep(index)
	}

	fn recall<M: Machine, C: Canonical<M, Key = Q>>(
		kept: Self::Kept,
		init: &M,
		bounds: Bounds,
		canonical: &C,
		states: impl Iterator<Item = u32>,
	) -> HashMap<u32, Q> {
		<Exact as Recall<Q>>::recall(kept, init, bounds, canonical, states)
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
		drop(record::<_, _, _, Full>(
			run,
			&properties,
			names,
			observe,
			&mut Hook::default(),
		));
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
	type Serial = Recorder<'static, Chain, Liveness, Chain, Exact>;
	assert_eq!(<Serial as Record<Chain, Chain, Exact>>::LIMIT, Some(u32::MAX - 1));
	assert_eq!(<Serial as Record<Chain, Chain, Exact>>::OVERFLOW, graph::OVERFLOW);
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
