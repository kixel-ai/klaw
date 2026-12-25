//! Searches matching by a quotient key against the unreduced graph's brute force.

#![expect(
	clippy::result_large_err,
	reason = "each error holds a small walk inline and is matched at once"
)]

use super::*;
use crate::{Quotient, Stats};

/// A walk whose nodes are copies of a smaller graph's, `key` mapping each to the one it copies.
struct Copies {
	init: Walk,
	key: [u8; 8],
	prop: Prop,
}

/// Which node each copy copies, `copies[u]` of each `u`.
fn keys(copies: &[u8]) -> [u8; 8] {
	let mut key = [0; 8];
	let nodes = (0..).zip(copies).flat_map(|(u, &n)| (0..n).map(move |_| u));
	for (slot, u) in key.iter_mut().zip(nodes) {
		*slot = u;
	}
	key
}

/// The mask over copies whose nodes are in `mask`.
fn spread(mask: u64, nodes: u8, key: &[u8; 8]) -> u64 {
	(0..nodes)
		.filter(|&s| has(mask, key[s as usize]))
		.fold(0, |set, s| set | 1 << s)
}

fn promise(next: &mut impl FnMut(u64) -> u64) -> Promise {
	match next(5) {
		0 | 1 => Promise::Unfair,
		2 => Promise::Weak(next(2) as u16),
		3 => Promise::Strong(2 + next(2) as u16),
		_ => Promise::Weak(9),
	}
}

/// A step of the smaller graph, whose copies lead from copy `i` to copy `i + shift`, and whether
/// the step predicate fails on them.
type Edge = (u8, u8, u8, Promise, bool);

/// `copies` copies of each of `nodes` nodes, every one alike: renumbering the copies by any shift
/// maps the graph to itself. So each copy has a fair cycle through it where any has, and the
/// quotient's stems are as long as the graph's.
fn lift(nodes: u8, copies: u8, edges: &[Edge], prop: Prop) -> Copies {
	let key = keys(&vec![copies; nodes as usize]);
	let total = nodes * copies;
	let mut steps = Vec::new();
	let mut bad = 0;
	for &(u, v, shift, class, fails) in edges {
		for i in 0..copies {
			let (from, to) = (u * copies + i, v * copies + (i + shift) % copies);
			steps.push((from, to, class));
			bad |= u64::from(fails) << (from * 8 + to);
		}
	}
	let prop = match prop {
		Prop::Eventually(p) => Prop::Eventually(spread(p, total, &key)),
		Prop::Settles(p) => Prop::Settles(spread(p, total, &key)),
		Prop::LeadsTo(p, q) => Prop::LeadsTo(spread(p, total, &key), spread(q, total, &key)),
		Prop::StepsSettle(_) => Prop::StepsSettle(bad),
	};
	Copies {
		init: walk(total, &steps),
		key,
		prop,
	}
}

fn edges(next: &mut impl FnMut(u64) -> u64, nodes: u8, copies: u8) -> Vec<Edge> {
	(0..next(8))
		.map(|_| {
			(
				next(u64::from(nodes)) as u8,
				next(u64::from(nodes)) as u8,
				next(u64::from(copies)) as u8,
				promise(next),
				next(3) == 0,
			)
		})
		.collect()
}

impl Copies {
	fn checker(&self) -> Checker<Walk, crate::Full, Quotient<impl Fn(&Walk) -> u8 + use<>>> {
		let key = self.key;
		checker(self.init.clone()).quotient(move |w: &Walk| key[w.at as usize])
	}

	fn live(&self, checker: Checker<Walk, crate::Full, Quotient<impl Fn(&Walk) -> u8>>) -> Result<Stats, Error<Walk>> {
		checker.live(&[self.prop.property()])
	}

	fn key(&self, node: u8) -> u8 {
		self.key[node as usize]
	}

	/// What a quotient must preserve of a step, or `None` of a stutter.
	fn shape(&self, &(from, to, class): &WalkStep) -> Option<(u8, Promise, bool)> {
		let bad = matches!(self.prop, Prop::StepsSettle(bad) if has(bad, from * 8 + to));
		(from != to).then(|| (self.key(to), class, bad))
	}

	/// Repeat the cycle, by the steps each lap that match the first's, until it returns to a
	/// state it began a lap in, then check that lasso against the machine alone.
	fn validate(&self, mut violation: Violation<Walk>) {
		let steps = &self.init.spec.steps;
		let lap = violation.cycle.take().expect("a lasso");
		let mut at = 0;
		for &event in &violation.trace.events {
			assert_eq!(steps[event].0, at, "the stem replays");
			at = steps[event].1;
		}
		let shapes: Vec<_> = lap.iter().map(|&event| self.shape(&steps[event])).collect();
		assert!(shapes.iter().all(Option::is_some), "a stutter in a cycle");
		let mut starts = vec![at];
		let mut events = lap;
		let mut laps = Vec::new();
		let first = loop {
			for &event in &events {
				assert_eq!(steps[event].0, at, "the cycle replays");
				at = steps[event].1;
			}
			assert_eq!(self.key(at), self.key(starts[0]), "the cycle returns to its key");
			laps.push(events);
			if let Some(first) = starts.iter().position(|&s| s == at) {
				break first;
			}
			starts.push(at);
			let mut from = at;
			events = shapes
				.iter()
				.map(|shape| {
					let event = steps
						.iter()
						.position(|step| step.0 == from && self.shape(step) == *shape)
						.expect("a state sharing the key takes the same step");
					from = steps[event].1;
					event
				})
				.collect();
		};
		let cycle = laps.split_off(first);
		violation.trace.events.extend(laps.concat());
		violation.cycle = Some(cycle.concat());
		validate(&self.init, self.prop, &violation);
	}

	/// The stem's length, if the property breaks, which each way to match states agrees on, and
	/// whether the cycle steps within a key.
	fn run(&self) -> Option<(usize, bool)> {
		let context = || format!("{:?} on {:?} by {:?}", self.prop, self.init.spec.steps, self.key);
		let mut found = Vec::new();
		for checker in [
			self.checker(),
			self.checker().fingerprint(),
			self.checker().audit(),
			self.checker().fingerprint().audit(),
		] {
			let result = self.live(checker);
			if result.is_ok() {
				found.push(None);
				continue;
			}
			let violation = violation(result);
			let steps = &self.init.spec.steps;
			let within = violation.cycle.as_ref().expect("a lasso").iter().any(|&event| {
				let (from, to, _) = steps[event];
				self.key(from) == self.key(to)
			});
			found.push(Some((violation.trace.events.len(), within)));
			self.validate(violation);
		}
		assert!(found.iter().all(|got| *got == found[0]), "{found:?}: {}", context());
		found[0]
	}
}

#[test]
fn a_fair_step_within_a_key_is_no_stutter() {
	// 0 and 1 share a key, stepping to each other and each on to 2.
	let pair = |inner, outer, prop| Copies {
		init: walk(3, &[(0, 1, inner), (1, 0, inner), (0, 2, outer), (1, 2, outer)]),
		key: [0, 0, 1, 0, 0, 0, 0, 0],
		prop,
	};
	let at_two = Prop::Eventually(0b100);
	// Flapping takes the class forever, so the step out is never owed.
	assert_eq!(pair(W, W, at_two).run(), Some((0, true)));
	assert_eq!(pair(S, S, at_two).run(), Some((0, true)));
	// Owed a class of its own, it is.
	assert_eq!(pair(W, Promise::Weak(1), at_two).run(), None);
	assert_eq!(pair(N, W, at_two).run(), None);

	// Every step between 0 and 1 breaks the predicate, though none leaves the key.
	let flap = Prop::StepsSettle(1 << 1 | 1 << 8);
	assert_eq!(pair(W, W, flap).run(), Some((0, true)));
	assert_eq!(pair(N, W, flap).run(), None);
	assert_eq!(pair(N, N, flap).run(), Some((0, true)));
}

#[test]
fn replays_the_step_that_breaks_the_predicate() {
	// Both of a state's steps within its key are unpromised, and only the second breaks it.
	let ring = Copies {
		init: walk(3, &[(0, 1, N), (0, 2, N), (1, 2, N), (1, 0, N), (2, 0, N), (2, 1, N)]),
		key: [0; 8],
		prop: Prop::StepsSettle(1 << 2 | 1 << 8 | 1 << (2 * 8 + 1)),
	};
	assert_eq!(ring.run(), Some((0, true)));
}

/// Random graphs whose nodes have interchangeable copies: the quotient's verdict and stem are
/// those brute force finds in the whole graph.
#[test]
fn matches_brute_force_on_random_lifts() {
	let mut next = random(0x510e_527f_ade6_82d1);
	let (mut broken, mut inner) = (0, 0);
	let cases = 6_000;
	for _ in 0..cases {
		let (nodes, copies) = [(1, 2), (1, 3), (1, 6), (2, 2), (2, 3), (3, 2)][next(6) as usize];
		let edges = edges(&mut next, nodes, copies);
		let prop = Prop::random(&mut next, nodes);
		let lifted = lift(nodes, copies, &edges, prop);
		let got = lifted.run();
		let expected = oracle(&lifted.init.spec, lifted.prop);
		assert_eq!(got.map(|(stem, _)| stem), expected, "{prop:?} on {edges:?}");
		broken += usize::from(got.is_some());
		inner += usize::from(got.is_some_and(|(_, within)| within));
	}
	assert!(
		(cases / 4..cases * 3 / 4).contains(&broken),
		"{broken} of {cases} broken"
	);
	assert!(inner >= cases / 20, "{inner} of {cases} cycle within a key");
}

/// Random graphs whose nodes have copies stepping to any copies of the same nodes, then often
/// one change: the audit accepts exactly the keys whose states behave alike, and with those the
/// quotient's verdict is what brute force finds in the whole graph. Its stem may be shorter, as
/// it reaches the key of a fair cycle, which the behavior may enter by another state.
#[test]
fn audits_accept_exactly_the_sound_quotients() {
	let mut next = random(0x9b05_688c_2b3e_6c1f);
	let (mut rejected, mut broken, mut shorter) = (0, 0, 0);
	let cases = 6_000;
	for _ in 0..cases {
		let nodes = 1 + next(3) as u8;
		let copies: Vec<u8> = (0..nodes).map(|_| 1 + next(2) as u8).collect();
		let key = keys(&copies);
		let total: u8 = copies.iter().sum();
		let of = |u: u8| (0..total).filter(move |&s| key[s as usize] == u);
		let mut steps = Vec::new();
		let mut bad = 0;
		for (u, v, _, class, fails) in edges(&mut next, nodes, 1) {
			for from in of(u) {
				// A step within a key leads to another copy, unless there is none.
				let mut to: Vec<u8> = of(v).filter(|&to| to != from).collect();
				if to.is_empty() {
					to.push(from);
				}
				let to = to[next(to.len() as u64) as usize];
				steps.push((from, to, class));
				bad |= u64::from(fails) << (from * 8 + to);
			}
		}
		let mut prop = match Prop::random(&mut next, nodes) {
			Prop::Eventually(p) => Prop::Eventually(spread(p, total, &key)),
			Prop::Settles(p) => Prop::Settles(spread(p, total, &key)),
			Prop::LeadsTo(p, q) => Prop::LeadsTo(spread(p, total, &key), spread(q, total, &key)),
			Prop::StepsSettle(_) => Prop::StepsSettle(bad),
		};
		let node = |next: &mut dyn FnMut(u64) -> u64| next(u64::from(total)) as u8;
		if !steps.is_empty() {
			let step = next(steps.len() as u64) as usize;
			match next(8) {
				0 => steps[step].1 = node(&mut next),
				1 => steps[step].2 = promise(&mut next),
				2 => drop(steps.remove(step)),
				3 => {
					let flip = 1 << node(&mut next);
					prop = match prop {
						Prop::Eventually(p) => Prop::Eventually(p ^ flip),
						Prop::Settles(p) => Prop::Settles(p ^ flip),
						Prop::LeadsTo(p, q) => Prop::LeadsTo(p, q ^ flip),
						Prop::StepsSettle(bad) => Prop::StepsSettle(bad ^ 1 << (steps[step].0 * 8 + steps[step].1)),
					};
				}
				_ => {}
			}
		}
		let copied = Copies {
			init: walk(total, &steps),
			key,
			prop,
		};

		let behavior = |s: u8| {
			let out = || steps.iter().filter(move |step| step.0 == s);
			let shapes: std::collections::HashSet<_> = out().filter_map(|step| copied.shape(step)).collect();
			let marks = prop.property().mark(&Walk {
				at: s,
				..copied.init.clone()
			});
			(shapes, marks, out().next().is_none())
		};
		let reached = distances(&copied.init.spec, 0, u64::MAX);
		let reached: Vec<u8> = (0..total).filter(|&s| reached[s as usize].is_some()).collect();
		let sound = reached.iter().all(|&a| {
			reached
				.iter()
				.all(|&b| copied.key(a) != copied.key(b) || behavior(a) == behavior(b))
		});

		let context = || format!("{prop:?} on {steps:?} by {key:?}");
		if !sound {
			let audited = std::panic::AssertUnwindSafe(|| drop(copied.live(copied.checker().audit())));
			let panic = std::panic::catch_unwind(audited).expect_err(&context());
			let message = panic.downcast_ref::<String>().expect("a message");
			assert!(message.contains("quotient key"), "{message}: {}", context());
			rejected += 1;
			continue;
		}
		let got = copied.run().map(|(stem, _)| stem);
		let expected = oracle(&copied.init.spec, prop);
		assert_eq!(got.is_some(), expected.is_some(), "{}", context());
		assert!(got <= expected, "{got:?} past {expected:?}: {}", context());
		broken += usize::from(got.is_some());
		shorter += usize::from(got < expected);
	}
	assert!(rejected >= cases / 20, "{rejected} of {cases} rejected");
	assert!(
		(cases / 5..cases * 3 / 4).contains(&broken),
		"{broken} of {cases} broken"
	);
	assert!(shorter < broken, "{shorter} of {broken} shorter");
}

#[test]
fn coverage_and_bounds_count_keys() {
	let ring = lift(
		3,
		2,
		&[(0, 1, 0, W, false), (1, 2, 1, W, false), (2, 0, 1, W, false)],
		Prop::Eventually(4),
	);
	let live = |states| {
		ring.checker()
			.max_states(states)
			.cover("two", |w, _| w.at >= 4)
			.live(&[ring.prop.property()])
	};
	let report = live(3).unwrap();
	assert_eq!(report.stats.distinct, 3);
	assert_eq!(report.witness("two").unwrap().events.len(), 2);
	assert!(matches!(live(2), Err(Error::Exceeded(_))));
}
