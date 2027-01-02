use std::sync::Arc;

use super::super::search::{Node, Outcome, search};
use super::*;
use crate::search::{Check, Find};
use crate::{HistoryStep, Rules, Transition};

struct Model;
impl History for Model {
	type State = u8;
	type Event = u8;
	fn init(&self, _: &mut Rules) -> u8 {
		0
	}
	fn events(&self, _: &[u8], _: &u8, out: &mut Vec<u8>) {
		out.extend([1, 2]);
	}
	fn step(&self, state: u8, event: &u8, cx: HistoryStep<'_, u8>) -> Transition {
		cx.accept(state * 3 + event)
	}
}

#[test]
fn capped_children_probe_once_even_when_evaluated_ahead() {
	use std::hash::{Hash, Hasher};

	#[derive(Clone)]
	struct Key(u8, Arc<AtomicUsize>);
	impl PartialEq for Key {
		fn eq(&self, other: &Self) -> bool {
			let same = self.0 == other.0;
			if same {
				self.1.fetch_add(1, Ordering::Relaxed);
			}
			same
		}
	}
	impl Eq for Key {}
	impl Hash for Key {
		fn hash<H: Hasher>(&self, hasher: &mut H) {
			self.0.hash(hasher);
		}
	}

	// The root and both parents fill the cap. Each parent's two children
	// revisit keys 1 and 2, so all four lookups must hit.
	let comparisons = Arc::new(AtomicUsize::new(0));
	let build = || {
		crate::history(Model)
			.up_to(2)
			.max_histories(3)
			.key(|s| Key(s % 3, comparisons.clone()))
			.assume_sound()
	};
	let mut parallel = build().threads(2);
	parallel.searches = Parallel { threads: 2, spread: 1 };
	let ahead = parallel.check().unwrap();
	assert_eq!(ahead.stats.distinct, 3);
	assert_eq!(ahead.stats.queue, 2);
	assert_eq!(comparisons.swap(0, Ordering::Relaxed), 4);
	assert_eq!(build().check().unwrap(), ahead);
	assert_eq!(comparisons.load(Ordering::Relaxed), 4);
}

#[test]
fn deferred_find_finishes_the_worker_batch_and_releases_keys() {
	let live = Arc::new(());
	let search = crate::history(Model).up_to(2).key(|s| (*s, live.clone())).audit();
	let goals = [("find".into(), |_: &Model, s: &u8, _: bool| *s >= 2)];
	let evaluator = Evaluator::new(
		&search.model,
		search.key.as_deref(),
		search.audit,
		search.histories,
		Find,
		false,
		&goals,
	);
	let level = Level {
		nodes: &[Node { parent: 0, event: 1 }, Node { parent: 0, event: 2 }],
		parents: 1..3,
		slot: 0,
		budget: usize::MAX,
		offers: &[1, 2, 1, 2],
		ends: &[2, 4],
		visit: Visit::Check,
		room: usize::MAX,
		hits: &[None],
		quiet_tags: &[],
	};
	let batch = spread(&evaluator, &level, Parallel { threads: 2, spread: 1 });
	assert_eq!(batch.len(), 2);
	assert!(batch.iter().all(|parent| parent.accepted() == 2));
	drop(batch);
	assert_eq!(Arc::strong_count(&live), 1);
}

#[test]
fn speculative_key_panic_after_the_first_excess_is_ignored() {
	let builder = crate::history(Model)
		.max_depth(3)
		.max_histories(3)
		.key(|state| {
			assert_ne!(*state, 7, "speculative projection");
			*state
		})
		.assume_sound();
	let evaluator = Evaluator::new(
		&builder.model,
		builder.key.as_deref(),
		builder.audit,
		builder.histories,
		Check,
		true,
		&builder.goals.0,
	);
	// Force the interleaving where both workers claim a parent before either
	// can stop the batch. The first parent exceeds the cap, so the second only
	// needs to probe acceptance, even though the level started within bounds.
	struct BothClaimed;
	impl<D: Mode, G: Fn(&Model, &u8, bool) -> bool> Ahead<Model, D, G> for BothClaimed {
		const ALONE: bool = false;

		fn extend<'a>(
			&self,
			evaluator: &Evaluator<'a, Model, D, G>,
			level: &Level<'_, u8>,
		) -> Vec<Extended<'a, u8, D::Hit>> {
			if level.parents.len() != 2 {
				return Vec::new();
			}
			let batch: Vec<_> = (0..2)
				.map(|slot| extend(evaluator, level, slot, &mut Vec::new(), &mut Scratch::default()))
				.collect();
			assert!(batch[1].panic.is_some());
			batch
		}
	}
	let result = search(
		&evaluator,
		builder.depth.0,
		builder.histories,
		&mut Default::default(),
		&BothClaimed,
	);
	let Outcome::Exceeded(err) = result else {
		panic!("must exceed the cap")
	};
	assert_eq!(err.trace, [1, 1]);
}

#[test]
fn threads_report_a_panicking_drop_of_the_state_a_find_ends_at() {
	struct State(Vec<u8>);
	impl Drop for State {
		fn drop(&mut self) {
			if self.0 == [0, 1] && !std::thread::panicking() {
				panic!("dropped the witness");
			}
		}
	}
	// Level two's parents fill two workers, so a worker finds the goal.
	struct Wide;
	impl History for Wide {
		type State = State;
		type Event = u8;
		fn init(&self, _: &mut Rules) -> State {
			State(Vec::new())
		}
		fn events(&self, path: &[u8], _: &State, out: &mut Vec<u8>) {
			out.extend(0..if path.is_empty() { 8 } else { 2 });
		}
		fn step(&self, mut state: State, event: &u8, cx: HistoryStep<'_, State>) -> Transition {
			state.0.push(*event);
			cx.accept(state)
		}
	}
	let goal = |_: &Wide, state: &State| state.0 == [0, 1];
	let message = |panic: Box<dyn std::any::Any + Send>| *panic.downcast::<&'static str>().unwrap();
	for depth in [2, 3] {
		let one = catch_unwind(|| crate::history(Wide).up_to(depth).find(goal));
		assert_eq!(message(one.unwrap_err()), "dropped the witness");
		let two = catch_unwind(|| crate::history(Wide).up_to(depth).threads(2).find(goal));
		assert_eq!(message(two.unwrap_err()), "dropped the witness", "up to {depth}");
	}
}

#[test]
fn capped_merge_level_stays_parallel_across_multiple_grains() {
	const PARENTS: u8 = 80;

	struct WideCapped {
		fail_last: bool,
		exceed_last: bool,
	}

	impl History for WideCapped {
		type State = u8;
		type Event = u8;

		fn init(&self, _: &mut Rules) -> u8 {
			0
		}

		fn events(&self, path: &[u8], _: &u8, out: &mut Vec<u8>) {
			if path.is_empty() {
				out.extend(1..=PARENTS);
			} else if path.len() == 1 {
				out.push(0);
			}
		}

		fn step(&self, state: u8, event: &u8, cx: HistoryStep<'_, u8>) -> Transition {
			if state == 0 {
				return cx.accept(*event);
			}
			if self.exceed_last && state == PARENTS {
				return cx.accept(PARENTS + 1);
			}
			let next = state;
			let (_, mut commit) = cx.commit(next);
			if self.fail_last && state == PARENTS {
				commit.require(false, "LastParentStep");
			}
			commit.done()
		}
	}

	// Root + PARENTS level-1 states fill max_histories(PARENTS + 1). Level 2 runs under
	// Visit::Capped with room == 0 across PARENTS > 64 parents (multiple worker grains).
	let cap = usize::from(PARENTS) + 1;
	let builder = crate::history(WideCapped {
		fail_last: false,
		exceed_last: false,
	})
	.up_to(2)
	.max_histories(cap)
	.key(|s| *s)
	.assume_sound();
	let key = builder.key.as_deref().unwrap();
	assert!(key.project_and_admit(&0, 0, false, &()));
	for p in 1..=PARENTS {
		assert!(key.project_and_admit(&p, 1, false, &()));
	}
	let evaluator = Evaluator::new(
		&builder.model,
		Some(key),
		builder.audit,
		builder.histories,
		Check,
		true,
		&builder.goals.0,
	);
	let nodes: Vec<_> = (1..=PARENTS).map(|event| Node { parent: 0, event }).collect();
	let offers = vec![0u8; usize::from(PARENTS)];
	let ends: Vec<u32> = (1..=u32::from(PARENTS)).collect();
	let level = Level {
		nodes: &nodes,
		parents: 1..cap,
		slot: 0,
		budget: usize::MAX,
		offers: &offers,
		ends: &ends,
		visit: Visit::Capped {
			per_depth: false,
			keep: false,
		},
		room: 0,
		hits: &[],
		quiet_tags: &[],
	};
	let batch = spread(&evaluator, &level, Parallel { threads: 2, spread: 1 });
	assert_eq!(
		batch.len(),
		usize::from(PARENTS),
		"Visit::Capped merged hits must not stop worker grains prematurely"
	);

	// End-to-end parity with serial across pass, late-parent violation, and late-parent excess.
	for (fail_last, exceed_last) in [(false, false), (true, false), (false, true)] {
		let build = || {
			crate::history(WideCapped { fail_last, exceed_last })
				.up_to(2)
				.max_histories(cap)
				.key(|s| *s)
		};
		for merges in [false, true] {
			let serial = if merges {
				build().audit_merges().check()
			} else {
				build().assume_sound().check()
			};
			let parallel = if merges {
				let mut p = build().audit_merges().threads(2);
				p.searches = Parallel { threads: 2, spread: 1 };
				p.check()
			} else {
				let mut p = build().assume_sound().threads(2);
				p.searches = Parallel { threads: 2, spread: 1 };
				p.check()
			};
			assert_eq!(
				parallel, serial,
				"fail={fail_last} exceed={exceed_last} merges={merges}"
			);
		}
	}

	// On a capped miss, a worker stops extending further offers of the same parent immediately.
	struct TwoOfferCap;
	impl History for TwoOfferCap {
		type State = u8;
		type Event = u8;
		fn init(&self, _: &mut Rules) -> u8 {
			0
		}
		fn events(&self, path: &[u8], _: &u8, out: &mut Vec<u8>) {
			if path.is_empty() {
				out.extend([1, 2]);
			} else if path.len() == 1 {
				out.extend([10, 20]);
			}
		}
		fn step(&self, state: u8, event: &u8, cx: HistoryStep<'_, u8>) -> Transition {
			if state == 0 {
				return cx.accept(*event);
			}
			assert_ne!(*event, 20, "second offer evaluated after capped miss");
			cx.accept(3)
		}
	}
	let builder = crate::history(TwoOfferCap)
		.up_to(2)
		.max_histories(3)
		.key(|s| *s)
		.assume_sound();
	let key = builder.key.as_deref().unwrap();
	for s in 0..3u8 {
		assert!(key.project_and_admit(&s, usize::from(s != 0), false, &()));
	}
	let evaluator = Evaluator::new(
		&builder.model,
		Some(key),
		builder.audit,
		builder.histories,
		Check,
		true,
		&builder.goals.0,
	);
	let level = Level {
		nodes: &[Node { parent: 0, event: 1 }, Node { parent: 0, event: 2 }],
		parents: 1..3,
		slot: 0,
		budget: usize::MAX,
		offers: &[10, 20, 10, 20],
		ends: &[2, 4],
		visit: Visit::Capped {
			per_depth: false,
			keep: false,
		},
		room: 0,
		hits: &[],
		quiet_tags: &[],
	};
	let batch = spread(&evaluator, &level, Parallel { threads: 2, spread: 1 });
	assert!(!batch.is_empty());
	assert!(batch.iter().all(|ext| ext.children.len() == 1 && ext.panic.is_none()));
}
