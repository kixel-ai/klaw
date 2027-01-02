//! A trace's memory and formatted size stay bounded on a machine whose state grows every step.
//!
//! Its own test binary, so the counting allocator measures nothing else.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use klaw::{Error, Machine, Step, Trace, WalkError};

/// The system allocator, counting the bytes the calling thread holds and the most it held.
struct Counting;

thread_local! {
	static HELD: Cell<isize> = const { Cell::new(0) };
	static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn record(bytes: isize) {
	// `try_with` because a thread's last deallocations may run after its locals are gone.
	let _ = HELD.try_with(|held| {
		held.set(held.get() + bytes);
		let _ = PEAK.try_with(|peak| peak.set(peak.get().max(held.get())));
	});
}

#[allow(unsafe_code, reason = "counting GlobalAlloc test harness")]
// SAFETY: every call forwards its layout and pointer contract to `System` unchanged, and only
// counts bytes besides.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		// SAFETY: the caller upholds `alloc`'s contract for `layout`.
		let ptr = unsafe { System.alloc(layout) };
		if !ptr.is_null() {
			record(layout.size().cast_signed());
		}
		ptr
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: the caller passes a pointer this allocator, so `System`, returned for `layout`.
		unsafe { System.dealloc(ptr, layout) };
		record(-layout.size().cast_signed());
	}
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The most bytes this thread held at once while running `f`, beyond what it held before.
fn peak<T>(f: impl FnOnce() -> T) -> (usize, T) {
	let before = HELD.with(Cell::get);
	PEAK.with(|peak| peak.set(before));
	let out = f();
	let peak = PEAK.with(Cell::get) - before;
	(peak.cast_unsigned(), out)
}

/// A log that every step appends to, so the state `n` steps in holds `n` entries and a trace
/// cloning each state would hold `O(n²)` of them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Log(Vec<u64>);

impl Machine for Log {
	type Event = ();

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		let (next, mut commit) = cx.mutate();
		next.0.push(self.0.len() as u64);
		commit.emit(|| self.0.len() + 1);
		commit.done()
	}

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
}

/// The bytes a bounded check of the log holds at its peak, checking the trace it returns.
fn bounded(depth: usize, by_states: bool) -> usize {
	let checker = klaw::checker(Log(Vec::new()));
	let checker = if by_states {
		checker.max_states(depth + 1)
	} else {
		checker.max_depth(depth)
	};
	let (bytes, result) = peak(|| checker.check());
	let Err(Error::Exceeded(exceeded)) = result else {
		panic!("expected the bound exceeded");
	};
	// A step past the last admitted state, at `depth`.
	assert_eq!(exceeded.trace.events.len(), depth + 1);
	assert_eq!(exceeded.trace.replay().finish().0.len(), depth + 1);
	bytes
}

/// The peak grows at most linearly with the depth: quadrupling it at most quadruples the bytes,
/// where a trace cloning every state would grow them sixteenfold, to 64 MB at the deeper bound.
#[test]
fn bounded_check_holds_linear_memory() {
	for by_states in [false, true] {
		let (short, long) = (bounded(1_000, by_states), bounded(4_000, by_states));
		assert!(
			long < short * 6,
			"{short} bytes at depth 1000, {long} at 4000 (by states: {by_states})"
		);
		// An eighth of what cloning each state would hold.
		assert!(long < 4_000 * 4_000 * 8 / 16, "{long} bytes at depth 4000");
	}
}

/// A small heap-backed key can still require replay from a large concrete
/// checkpoint. Fill the prefix without spending quadratic time hashing logs.
#[test]
fn prefix_checkpoints_hold_linear_log_memory() {
	let bounded_by_key = |states| {
		let search = klaw::checker(Log(Vec::new()))
			.quotient(|s| Box::new(s.0.len()))
			.assume_sound()
			.max_states(states);
		let (bytes, result) = peak(|| search.check());
		let Err(Error::Exceeded(exceeded)) = result else {
			panic!("expected the bound exceeded");
		};
		assert_eq!(exceeded.stats.distinct, states);
		assert_eq!(exceeded.trace.events.len(), states);
		bytes
	};
	// The same 4x growth and allowance as bounded_check_holds_linear_memory.
	let short = bounded_by_key(1 << 12);
	let full = bounded_by_key(1 << 14);
	assert!(
		full < short * 6,
		"{short} bytes at 4096 states, {full} at the last slot"
	);
}

/// A long trace formats only its first 16 and last 48 steps, naming how many it elides.
#[test]
fn long_trace_formats_its_ends() {
	let Err(error) = klaw::checker(Log(Vec::new())).max_depth(199).check() else {
		panic!("expected the bound exceeded");
	};
	let text = format!("{error:?}");
	assert!(text.contains("\n16: ()\n"), "{text}");
	assert!(
		text.contains("\n... 136 steps elided; replay the trace for them ...\n153: ()\n"),
		"{text}"
	);
	assert!(!text.contains("\n17: ()\n"), "{text}");
	assert!(text.contains("\n200: ()\n"), "{text}");
	assert!(text.contains("   outputs: [200]\n"), "{text}");
	// The header, the initial state, 64 steps of three lines each, and the elision.
	assert_eq!(text.lines().count(), 1 + 1 + 64 * 3 + 1);

	// `Display` shows the same text, so `?` into a boxed error reports the elided trace.
	assert_eq!(error.to_string(), text);
	let Error::Exceeded(exceeded) = error else {
		panic!("expected the bound exceeded");
	};
	assert_eq!(exceeded.to_string(), text);
	let boxed: Box<dyn std::error::Error> = Box::new(exceeded);
	assert_eq!(boxed.to_string(), text);
}

/// A capture-free predicate needs no storage, so any allocation would come from the name.
#[test]
fn a_literal_property_name_needs_no_allocation() {
	let (bytes, _property) = peak(|| klaw::Property::<Log>::eventually("Logged", |log| !log.0.is_empty()));
	// Cloneable properties share predicates through an `Arc`, whose allocation is the only
	// storage needed for a capture-free closure.
	assert_eq!(bytes, 16);
}

/// An error is a tag and a pointer however large the machine, so no caller's `Result` grows.
#[test]
fn errors_stay_small() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Wide([u64; 32]);

	impl Machine for Wide {
		type Event = ();

		fn events(&self, _: &mut Vec<()>) {}

		fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
			cx.refuse()
		}
	}

	assert!(size_of::<Wide>() > 128);
	assert!(size_of::<Error<Trace<Wide>>>() <= 16);
	assert!(size_of::<Error<Vec<[u64; 32]>>>() <= 16);
	assert!(size_of::<WalkError<Wide>>() <= 16);
}

#[test]
fn traces_and_steps_are_cloneable_comparable_and_debuggable() {
	let Error::Exceeded(exceeded) = klaw::checker(Log(Vec::new())).max_depth(2).check().unwrap_err() else {
		panic!("expected a depth bound");
	};
	let trace = exceeded.trace;
	assert_eq!(trace.clone(), trace);

	let steps = trace.replay().steps();
	assert_eq!(steps.clone(), steps);
	assert!(format!("{:?}", steps[0]).contains("TraceStep"));
}

#[test]
fn machine_bounds_suffice_for_trace_and_walk() {
	fn check<M: Machine>(trace: &Trace<M>) {
		assert_eq!(*trace, trace.clone());
		let steps = trace.replay().steps();
		assert_eq!(steps, steps.clone());
		let mut walk = klaw::walk(trace.init.clone());
		walk.run(trace.events.clone()).unwrap();
		assert_eq!(walk.as_trace(), trace);
	}
	let Err(Error::Exceeded(exceeded)) = klaw::checker(Log(vec![])).max_depth(1).check() else {
		panic!("expected a depth bound");
	};
	check(&exceeded.trace);
}
