//! One test in its own binary so these counters see all search workers and no other tests.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use klaw::{Fair, Fairness, History, HistoryStep, Machine, Property, Step, Transition, checker, refinement};

static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// GlobalAlloc's default realloc goes through alloc and dealloc, so a growing
// buffer counts as a new allocation and both buffers contribute to the peak.
struct Counting;

// SAFETY: forward every pointer and layout to System unchanged. The atomic bookkeeping
// cannot allocate or unwind, even while a worker unwinds.
#[allow(unsafe_code, reason = "counting GlobalAlloc test harness")]
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		// SAFETY: the caller supplied a valid allocation layout.
		let ptr = unsafe { System.alloc(layout) };
		if !ptr.is_null() {
			ALLOCS.fetch_add(1, Relaxed);
			let live = LIVE.fetch_add(layout.size(), Relaxed).wrapping_add(layout.size());
			PEAK.fetch_max(live, Relaxed);
		}
		ptr
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		LIVE.fetch_sub(layout.size(), Relaxed);
		// SAFETY: this allocator obtained ptr from System for the same layout.
		unsafe { System.dealloc(ptr, layout) };
	}
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn budget(name: &str, states: usize, max_allocs: usize, max_bytes: usize, run: impl FnOnce() -> usize) {
	// Keep LIVE across measurements. Even freeing an older allocation during
	// the check must be accounted for. Search joins its workers before returning.
	let held = LIVE.load(Relaxed);
	PEAK.store(held, Relaxed);
	let before = ALLOCS.load(Relaxed);
	let distinct = run();
	let allocs = ALLOCS.load(Relaxed) - before;
	let bytes = PEAK.load(Relaxed) - held;
	assert_eq!(distinct, states, "{name}");
	assert!(allocs > 0 && bytes > 0, "{name}: empty measurement");
	eprintln!("{name}: {allocs} allocations, {bytes} peak bytes / {states} states");
	assert!(allocs <= max_allocs, "{name}: {allocs} allocations exceed {max_allocs}");
	assert!(
		bytes <= states * max_bytes,
		"{name}: {bytes} bytes exceed {max_bytes} bytes/state"
	);
}

// A binary tree fans out into parallel lanes. A run can circle a level
// forever unless fairness forces it to advance.
const WIDTH: usize = 4096;
const END: usize = 175 * WIDTH;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Lanes {
	at: usize,
	end: usize,
	strong: bool,
}

impl Machine for Lanes {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		if self.at < WIDTH {
			out.extend([self.at * 2, self.at * 2 + 1]);
		} else if self.at < self.end {
			out.extend([(self.at / WIDTH) * WIDTH + (self.at + 1) % WIDTH, self.at + WIDTH]);
		}
	}

	fn step(&self, event: &usize, cx: Step<'_, Self>) -> Transition {
		cx.update(|next| next.at = *event)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.at >= self.end { Ok(()) } else { Err("unfinished") }
	}
}

impl Fair for Lanes {
	type Class = bool;

	fn fairness(&self, _: &usize, next: &Self, out: &mut Vec<Fairness<bool>>) {
		if self.at < WIDTH || self.strong && self.at % 2 == 1 {
			// At odd positions require a step, which either switches or advances.
			out.push(Fairness::Weak(false));
		} else if next.at == self.at + WIDTH {
			// In the strong case progress is promised only at even positions.
			out.push(if self.strong {
				Fairness::Strong(true)
			} else {
				Fairness::Weak(true)
			});
		}
	}
}

struct Binary;

impl History for Binary {
	type Event = bool;
	type State = ();

	fn init(&self, _: &mut klaw::Rules) {}

	fn events(&self, _: &[bool], _: &(), out: &mut Vec<bool>) {
		out.extend([false, true]);
	}

	fn step(&self, (): (), _: &bool, cx: HistoryStep<'_, ()>) -> Transition {
		cx.accept(())
	}
}

/// Every history of one event is a dead end.
struct DeadEnds;

const DEAD_ENDS: u16 = 1 << 12;

impl History for DeadEnds {
	type Event = u16;
	type State = u16;

	fn init(&self, _: &mut klaw::Rules) -> u16 {
		0
	}

	fn events(&self, history: &[u16], _: &u16, out: &mut Vec<u16>) {
		if history.is_empty() {
			out.extend(0..DEAD_ENDS);
		}
	}

	fn step(&self, _: u16, event: &u16, cx: HistoryStep<'_, u16>) -> Transition {
		cx.accept(event + 1)
	}

	fn quiet(&self, _: &u16) -> Result<(), &'static str> {
		Ok(())
	}
}

const HEAP_WIDTH: usize = 4096;
const HEAP_END: usize = HEAP_WIDTH * 175;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct HeapLanes {
	at: usize,
	end: usize,
	bytes: Vec<u8>,
}

impl Machine for HeapLanes {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		if self.at < HEAP_WIDTH {
			out.extend([self.at * 2, self.at * 2 + 1]);
		} else if self.at < self.end {
			out.extend([
				(self.at / HEAP_WIDTH) * HEAP_WIDTH + (self.at + 1) % HEAP_WIDTH,
				self.at + HEAP_WIDTH,
			]);
		}
	}

	fn step(&self, event: &usize, cx: Step<'_, Self>) -> Transition {
		cx.update(|next| next.at = *event)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.at >= self.end { Ok(()) } else { Err("unfinished") }
	}
}

impl Fair for HeapLanes {
	type Class = bool;

	fn fairness(&self, _: &usize, next: &Self, out: &mut Vec<Fairness<bool>>) {
		if self.at < HEAP_WIDTH {
			out.push(Fairness::Weak(false));
		} else if next.at == self.at + HEAP_WIDTH {
			out.push(Fairness::Weak(true));
		}
	}
}

#[test]
fn memory_budget() {
	let lanes = || Lanes {
		at: 1,
		end: WIDTH * 2,
		strong: false,
	};
	let small = || checker(lanes());
	// Three runs each on Linux arm64 and x86-64, Rust 1.101. Serial counts were
	// identical, with peak bytes rounded up to whole bytes per state. History only
	// allocates as its level buffers grow, never for each history.
	let states = 3 * WIDTH - 1;
	budget("safety", states, 24, 37, || small().check().unwrap().stats.distinct);
	// All positions on a ring can stay on it or advance to the next ring.
	let ring = |s: &Lanes| if s.at < WIDTH { s.at } else { WIDTH - 1 + s.at / WIDTH };
	// A reduction keeps its small exact keys and queues concrete states separately.
	budget("quotient", WIDTH + 1, 28, 48, || {
		small().quotient(ring).assume_sound().check().unwrap().stats.distinct
	});
	budget("history", (1 << 13) - 1, 109, 9, || {
		klaw::history(Binary).up_to(12).check().unwrap().stats.distinct
	});
	budget("history dead ends", usize::from(DEAD_ENDS) + 1, 48, 31, || {
		klaw::history(DeadEnds).up_to(2).check().unwrap().stats.distinct
	});
	// Four workers peaked at ~2,460–2,490 / ~2,700–2,775 allocations and ~67 / ~101 bytes per
	// state. Peaks vary by up to 10 B/state across scheduling, so keep slack while staying
	// strictly below the pre-redesign 4,096 / 90 and 4,096 / 114 caps.
	budget("parallel safety", states, 3_072, 82, || {
		small().threads(4).check().unwrap().stats.distinct
	});
	budget("parallel witness", states, 3_072, 108, || {
		let report = small().threads(4).cover("end", |s| s.at == 2 * WIDTH).check().unwrap();
		assert_eq!(report.witness("end").unwrap().replay().finish().at, 2 * WIDTH);
		report.stats.distinct
	});
	budget("canonical", WIDTH + 1, 28, 48, || {
		small().canonical(ring).assume_sound().check().unwrap().stats.distinct
	});
	let finished = |s: &Lanes| s.at >= s.end;
	let done = || Property::eventually("finished", finished);
	budget("serial liveness", states, 148, 60, || {
		small().property(done()).live().unwrap().stats.distinct
	});
	// Serial liveness past `SPLIT` (16,384) exercises the sharded 128-bit `Index`
	// (measured 3,236 allocations and 56.14 B/state on Linux x86-64).
	let sharded_live_states = 16 * WIDTH - 1;
	budget("serial liveness sharded", sharded_live_states, 3_500, 60, || {
		checker(Lanes {
			at: 1,
			end: WIDTH * 15,
			strong: false,
		})
		.property(done())
		.live()
		.unwrap()
		.stats
		.distinct
	});
	budget("properties", states, 170, 60, || {
		small()
			.property(Property::recoverable("finish possible", finished))
			.properties()
			.unwrap()
			.stats
			.distinct
	});
	budget("quotient liveness", WIDTH + 1, 124, 84, || {
		small()
			.quotient(ring)
			.assume_sound()
			.property(done())
			.live()
			.unwrap()
			.stats
			.distinct
	});
	budget("refinement", states, 16_412, 44, || {
		checker(refinement(lanes(), lanes(), Lanes::clone))
			.check()
			.unwrap()
			.stats
			.distinct
	});
	// Merge adjacent pairs of terminal histories, keeping the root separate.
	// The compact index peaked at 209,120 bytes for 2,049 states on Linux x86-64.
	budget("keyed history", usize::from(DEAD_ENDS) / 2 + 1, 61, 103, || {
		klaw::history(DeadEnds)
			.up_to(2)
			.key(|id| id.div_ceil(2))
			.assume_sound()
			.check()
			.unwrap()
			.stats
			.distinct
	});
	// 33,632–33,644 allocations, 200 B/state. Same rounding and slack as above.
	budget("parallel history", (1 << 14) - 1, 33_792, 216, || {
		klaw::history(Binary)
			.up_to(13)
			.threads(4)
			.check()
			.unwrap()
			.stats
			.distinct
	});
	// Four threads used ~16,452–18,247 allocations (down from ~27k) and
	// 96.5 B/state. Allow half a pointer of slack for scheduling and table
	// layout, so storing one more word of each state fails.
	for strong in [false, true] {
		let check = || {
			checker(Lanes {
				at: 1,
				end: END,
				strong,
			})
			.threads(4)
		};
		let done = || Property::eventually("finished", |s: &Lanes| s.at >= END);
		let states = END + WIDTH - 1;
		budget(if strong { "SF" } else { "WF" }, states, states / 30, 101, || {
			check().property(done()).live().unwrap().stats.distinct
		});
	}
	let heap = || {
		checker(HeapLanes {
			at: 1,
			end: HEAP_END,
			bytes: vec![0; 32],
		})
		.threads(4)
	};
	let done = || Property::eventually("finished", |s: &HeapLanes| s.at >= HEAP_END);
	let states = HEAP_END + HEAP_WIDTH - 1;
	budget("heap liveness", states, states * 3, 101, || {
		heap().property(done()).live().unwrap().stats.distinct
	});
	// Serial `< SPLIT` heap-backed safety: shallow states stay in Prefix without
	// duplicating the frontier queue, and deep states use checkpoint replay
	// rather than retaining every 2 KiB buffer.
	let small_heap = HeapLanes {
		at: 1,
		end: HEAP_WIDTH * 2,
		bytes: vec![0; 32],
	};
	let small_heap_states = 3 * HEAP_WIDTH - 1;
	// 28,689 allocations and 84.0 B/state on Linux x86-64: each step clones into
	// `spare` (`#[derive(Clone)]`), shallow identity admission moves `spare`
	// straight into `Prefix::keys` without cloning, and pops clone without
	// duplicating the unexpanded frontier in a separate queue.
	budget("serial heap", small_heap_states, 30_000, 86, || {
		checker(small_heap).check().unwrap().stats.distinct
	});

	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct DeepHeap {
		at: usize,
		end: usize,
		payload: Vec<u8>,
	}
	impl Machine for DeepHeap {
		type Event = ();
		fn events(&self, out: &mut Vec<()>) {
			if self.at < self.end {
				out.push(());
			}
		}
		fn step(&self, (): &(), cx: Step<'_, Self>) -> Transition {
			cx.update(|next| next.at += 1)
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
	const DEEP_STATES: usize = 2048;
	// 4,255 allocations and 198.2 B/state on Linux x86-64: retaining all 2,048
	// 2 KiB buffers would exceed 2,048 B/state instead of staying under 220 B/state.
	budget("deep heap", DEEP_STATES, 4_300, 205, || {
		checker(DeepHeap {
			at: 0,
			end: DEEP_STATES - 1,
			payload: vec![0; 2048],
		})
		.check()
		.unwrap()
		.stats
		.distinct
	});
}
