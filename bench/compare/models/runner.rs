//! Times klaw, and a [`Rival`], on the comparison models.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Debug;
use std::hash::Hash;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use klaw::{Fair, Machine, Property};

use crate::async_sem::keyed::{Keyed, Path, Progress, Record};
use crate::send_credit::world::{self, Action, World, configs};
use crate::{abp, async_sem};

/// Cache-line-padded atomic counter so `dealloc` and steady-state `alloc` never contend on `PEAK`.
#[repr(align(128))]
struct Padded(AtomicUsize);

/// Tracks exact live heap bytes and their high-water mark across threads.
///
/// Separate from [`PeakAlloc`] so unit tests can exercise the accounting directly without installing
/// a process-wide allocator.
pub struct PeakCounter {
	live: Padded,
	peak: Padded,
}

impl PeakCounter {
	pub const fn new() -> Self {
		Self {
			live: Padded(AtomicUsize::new(0)),
			peak: Padded(AtomicUsize::new(0)),
		}
	}

	/// Start a measurement window on the main thread before any worker threads spawn.
	///
	/// Returns the currently live baseline bytes so startup allocations are excluded.
	pub fn begin(&self) -> usize {
		let held = self.live.0.load(Ordering::Acquire);
		self.peak.0.store(held, Ordering::Release);
		held
	}

	/// Finish a measurement window after all worker threads have joined.
	pub fn end(&self, held: usize) -> usize {
		self.peak
			.0
			.load(Ordering::Acquire)
			.checked_sub(held)
			.expect("peak heap never drops below its starting baseline")
	}

	#[inline]
	fn add(&self, bytes: usize) {
		if bytes == 0 {
			return;
		}
		// Every allocation's `add` happens-before its matching `sub`, so the total modification
		// order of `live` stays non-negative and `peak` is monotonically non-decreasing inside a
		// measurement window.
		let live = self.live.0.fetch_add(bytes, Ordering::Relaxed).wrapping_add(bytes);
		if live > self.peak.0.load(Ordering::Relaxed) {
			self.peak.0.fetch_max(live, Ordering::Relaxed);
		}
	}

	#[inline]
	fn sub(&self, bytes: usize) {
		if bytes != 0 {
			self.live.0.fetch_sub(bytes, Ordering::Relaxed);
		}
	}

	/// Forward `alloc` to `System` and record live/peak bytes on success.
	///
	/// # Safety
	///
	/// Caller must uphold [`GlobalAlloc::alloc`] invariants for `layout`.
	pub unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		// SAFETY: caller upholds `GlobalAlloc::alloc` for `layout`.
		let ptr = unsafe { System.alloc(layout) };
		if !ptr.is_null() {
			self.add(layout.size());
		}
		ptr
	}

	/// Forward `alloc_zeroed` to `System` and record live/peak bytes on success.
	///
	/// # Safety
	///
	/// Caller must uphold [`GlobalAlloc::alloc_zeroed`] invariants for `layout`.
	pub unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
		// SAFETY: caller upholds `GlobalAlloc::alloc_zeroed` for `layout`.
		let ptr = unsafe { System.alloc_zeroed(layout) };
		if !ptr.is_null() {
			self.add(layout.size());
		}
		ptr
	}

	/// Record the freed bytes before returning `ptr` to `System` so a concurrent reallocation on
	/// another thread never transiently double-counts the recycled block.
	///
	/// # Safety
	///
	/// Caller must uphold [`GlobalAlloc::dealloc`] invariants for `ptr` and `layout`.
	pub unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		self.sub(layout.size());
		// SAFETY: caller upholds `GlobalAlloc::dealloc` for `ptr` and `layout`.
		unsafe { System.dealloc(ptr, layout) };
	}

	/// Forward `realloc` to `System` and update live/peak bytes by the exact net delta.
	///
	/// Shrinking subtracts before `System.realloc` (restoring on failure) to avoid transient
	/// double-counting; growing adds only after `System.realloc` succeeds.
	///
	/// # Safety
	///
	/// Caller must uphold [`GlobalAlloc::realloc`] invariants for `ptr`, `layout`, and `new_size`.
	pub unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
		let old_size = layout.size();
		if new_size < old_size {
			let delta = old_size - new_size;
			self.sub(delta);
			// SAFETY: caller upholds `GlobalAlloc::realloc`.
			let next = unsafe { System.realloc(ptr, layout, new_size) };
			if next.is_null() {
				self.add(delta);
			}
			return next;
		}
		// SAFETY: caller upholds `GlobalAlloc::realloc`.
		let next = unsafe { System.realloc(ptr, layout, new_size) };
		if !next.is_null() {
			self.add(new_size - old_size);
		}
		next
	}
}

impl Default for PeakCounter {
	fn default() -> Self {
		Self::new()
	}
}

static COUNTER: PeakCounter = PeakCounter::new();

/// Process-wide `System` wrapper installed only in `klaw-compare-heap`.
///
/// Uninstrumented binaries (`klaw-compare`) do not install this allocator, so throughput and OS
/// `VmHWM` runs pay zero allocator overhead.
pub struct PeakAlloc;

// SAFETY: forwards every allocation call unchanged to `System`; atomic bookkeeping cannot
// allocate, lock, or unwind, including while a worker unwinds.
unsafe impl GlobalAlloc for PeakAlloc {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		// SAFETY: caller upholds `GlobalAlloc::alloc`.
		unsafe { COUNTER.alloc(layout) }
	}

	unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
		// SAFETY: caller upholds `GlobalAlloc::alloc_zeroed`.
		unsafe { COUNTER.alloc_zeroed(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: caller upholds `GlobalAlloc::dealloc`.
		unsafe { COUNTER.dealloc(ptr, layout) }
	}

	unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
		// SAFETY: caller upholds `GlobalAlloc::realloc`.
		unsafe { COUNTER.realloc(ptr, layout, new_size) }
	}
}

/// One step outside klaw, by the code klaw steps, panicking if it breaks a rule.
pub trait Next: Machine {
	fn next(&self, event: Self::Event) -> Option<Self>;
}

impl<const S: usize, const G: usize> Next for World<S, G> {
	fn next(&self, action: Action) -> Option<Self> {
		let mut next = None;
		self.take(action, || next.insert(*self)).ok()?;
		let next = next.expect("an accepted action steps");
		self.transition(&action, &next).expect("transition rule violated");
		Some(next)
	}
}

impl<const N: usize, const C: usize> Next for abp::Abp<N, C> {
	fn next(&self, event: abp::Event) -> Option<Self> {
		let mut next = None;
		self.take(event, || next.insert(self.clone()))
			.ok()?
			.expect("step rule violated");
		next
	}
}

/// The checker klaw is measured against. Only `main.rs` names it, so the merge queue builds the rest
/// of the runner without fetching it.
pub trait Rival {
	/// Check every state of `model` on `threads` threads, returning how many are distinct and the
	/// finished search, whose memory must not be freed while the clock runs.
	fn check<M>(&self, threads: usize, model: M) -> (usize, impl Sized)
	where
		M: Next + Debug + Send + Sync + 'static,
		M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static;
}

struct KlawOnly;

impl Rival for KlawOnly {
	#[expect(
		refining_impl_trait,
		reason = "a diverging body has no search type for rustc to infer"
	)]
	fn check<M>(&self, _: usize, _: M) -> (usize, ()) {
		panic!("Stateright requested from a klaw-only build")
	}
}

#[derive(Clone, Copy)]
enum Metric {
	VmHwm,
	Heap { held: usize },
}

impl Metric {
	fn finish(self) -> (usize, &'static str) {
		match self {
			Self::VmHwm => (peak_rss(), "vmhwm"),
			Self::Heap { held } => {
				let peak = COUNTER.end(held);
				assert!(
					peak > 0,
					"PeakAlloc recorded 0 bytes; install `runner::PeakAlloc` as #[global_allocator]"
				);
				(peak, "heap")
			}
		}
	}
}

fn measure_klaw<M: Fair<Class: Send> + Debug + Send + Sync>(
	mode: &str,
	model: M,
	property: Property<'_, M>,
	metric: Metric,
) {
	let start = Instant::now();
	let checker = klaw::checker(model);
	// Not `threads(1)`, which runs the parallel search on one thread.
	let eight = 8;
	let report = match mode {
		"klaw-check-1" => checker.check(),
		"klaw-check-8" => checker.threads(eight).check(),
		"klaw-live-1" => checker.property(property).live(),
		"klaw-live-8" => checker.threads(eight).property(property).live(),
		_ => panic!("unknown klaw mode {mode}"),
	}
	.unwrap();
	finish(start, report.stats.distinct, metric);
}

/// Print how long since `start` the search that visited `distinct` states took, and its peak memory.
fn finish(start: Instant, distinct: usize, metric: Metric) {
	let seconds = start.elapsed().as_secs_f64();
	// Read peak before `println!` so stdout buffer allocations are not charged to the search.
	let (peak, tag) = metric.finish();
	println!("pass,{distinct},{seconds:.9},{peak},{tag}");
}

fn measure_rival<M>(rival: &impl Rival, threads: usize, model: M, metric: Metric)
where
	M: Next + Debug + Send + Sync + 'static,
	M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static,
{
	let start = Instant::now();
	let (distinct, _search) = rival.check(threads, model);
	finish(start, distinct, metric);
}

fn run<M: Next + Fair<Class: Send> + Debug + Send + Sync + 'static>(
	rival: &impl Rival,
	tool: &str,
	model: M,
	property: Property<'_, M>,
	metric: Metric,
) where
	M::Event: Clone + Debug + PartialEq + Eq + Hash + Send + Sync + 'static,
{
	match tool {
		"stateright-1" => measure_rival(rival, 1, model, metric),
		"stateright-8" => measure_rival(rival, 8, model, metric),
		mode => measure_klaw(mode, model, property, metric),
	}
}

/// Scaling uses the parallel search even for the one-thread baseline.
fn measure_scaling(threads: usize) {
	let model = configs::four_groups();
	let inline_bytes = std::mem::size_of_val(&model);
	let start = Instant::now();
	let checker = klaw::checker(model);
	let stats = checker.threads(threads).check().unwrap().stats;
	let seconds = start.elapsed().as_secs_f64();
	println!(
		"pass,{},{},{inline_bytes},{seconds:.9},{}",
		stats.distinct,
		stats.generated,
		peak_rss()
	);
}

/// Time a one-thread history search run `checks` times over, as one is too short to time.
fn measure_history(tool: &str, checks: usize, check: impl Fn() -> usize, metric: Metric) {
	assert_eq!(tool, "klaw-history-1", "only klaw's histories poll futures");
	let start = Instant::now();
	finish(start, (0..checks).map(|_| check()).sum(), metric);
}

fn async_sem() -> usize {
	let histories = klaw::history(async_sem::Model).max_depth(async_sem::DEPTH);
	histories.check().unwrap().stats.distinct
}

/// Takes the key as sound, as the models' tests audit it.
fn async_sem_keyed<R: Record>() -> usize {
	let histories = klaw::history(Keyed::<R>::new()).max_depth(R::DEPTH).key(R::key);
	histories.assume_sound().check().unwrap().stats.distinct
}

/// Full Linux process peak resident set size (`VmHWM`) for the public comparison and scaling tables.
///
/// `run.py` refuses to measure outside Linux, which alone has `/proc/self/status`.
fn peak_rss() -> usize {
	let status = std::fs::read_to_string("/proc/self/status").expect("read process status");
	let kib = status
		.lines()
		.find_map(|line| line.strip_prefix("VmHWM:"))
		.and_then(|value| value.trim().strip_suffix(" kB"))
		.expect("process status lacks VmHWM: in KiB");
	kib.trim().parse::<usize>().expect("valid KiB") * 1024
}

fn run_args(rival: &impl Rival, args: &[String], metric: Metric) {
	let [case, tool] = args else {
		panic!("expected: <case> <tool> or --scaling <threads>");
	};
	match case.as_str() {
		"credit-live" => run(rival, tool, configs::live(None), world::quiets(), metric),
		"credit-streams" => run(rival, tool, configs::streams(None), world::quiets(), metric),
		"credit-four" => run(rival, tool, configs::four_groups(), world::quiets(), metric),
		"credit-five-live" => run(rival, tool, configs::five_groups_live(), world::quiets(), metric),
		"abp" => run(rival, tool, abp::Abp::<2, 4>::new(), abp::progress(), metric),
		"async-sem" => measure_history(tool, 1_000, async_sem, metric),
		"async-sem-keyed" => measure_history(tool, 1_000, async_sem_keyed::<Path>, metric),
		"async-sem-merged" => measure_history(tool, 30, async_sem_keyed::<Progress<5>>, metric),
		_ => panic!("unknown case {case}"),
	}
}

/// Measure what the command line names using OS `VmHWM`, taking Stateright's samples from `rival`.
pub fn main(rival: &impl Rival) {
	let args: Vec<_> = std::env::args().skip(1).collect();
	if let [flag, threads] = args.as_slice()
		&& flag == "--scaling"
	{
		return measure_scaling(threads.parse().unwrap());
	}
	run_args(rival, args.as_slice(), Metric::VmHwm);
}

/// Measure klaw alone using OS `VmHWM` and the default allocator.
pub fn main_klaw() {
	main(&KlawOnly);
}

/// Measure klaw alone using exact [`PeakAlloc`] live heap bytes.
///
/// The calling binary must install `#[global_allocator] static ALLOCATOR: PeakAlloc = PeakAlloc;`.
pub fn main_heap() {
	let args: Vec<_> = std::env::args().skip(1).collect();
	assert!(
		!matches!(args.as_slice(), [flag, _] if flag == "--scaling"),
		"--scaling uses the uninstrumented klaw-compare binary"
	);
	// Snapshot baseline live heap after CLI arg parsing, before model setup or search allocation.
	let metric = Metric::Heap { held: COUNTER.begin() };
	run_args(&KlawOnly, args.as_slice(), metric);
}

#[cfg(test)]
mod test {
	use std::alloc::Layout;
	use std::sync::{Arc, Barrier};
	use std::thread;

	use super::PeakCounter;

	#[test]
	fn peak_counter_tracks_alloc_realloc_dealloc_and_baseline() {
		let counter = PeakCounter::new();
		let pre = Layout::from_size_align(128, 8).unwrap();
		// SAFETY: valid layout allocated and deallocated on `counter`.
		let pre_ptr = unsafe { counter.alloc(pre) };
		assert!(!pre_ptr.is_null());

		// Baseline excludes allocations that existed before the measurement window.
		let held = counter.begin();
		assert_eq!(held, 128);
		assert_eq!(counter.end(held), 0);

		let a = Layout::from_size_align(1000, 8).unwrap();
		let b = Layout::from_size_align(2500, 16).unwrap();
		// SAFETY: valid layouts paired with their allocations on `counter`.
		unsafe {
			let pa = counter.alloc(a);
			assert!(!pa.is_null());
			assert_eq!(counter.end(held), 1000);

			let pb = counter.alloc_zeroed(b);
			assert!(!pb.is_null());
			assert_eq!(counter.end(held), 3500);

			// Growing realloc raises peak by exact delta; shrinking preserves peak.
			let pa = counter.realloc(pa, a, 1600);
			assert!(!pa.is_null());
			assert_eq!(counter.end(held), 4100);

			let a_grown = Layout::from_size_align(1600, 8).unwrap();
			let pa = counter.realloc(pa, a_grown, 400);
			assert!(!pa.is_null());
			assert_eq!(counter.end(held), 4100);

			let a_shrunk = Layout::from_size_align(400, 8).unwrap();
			counter.dealloc(pa, a_shrunk);
			counter.dealloc(pb, b);
			assert_eq!(counter.end(held), 4100);

			// Re-allocating below the prior peak does not move it; exceeding it does by exact bytes.
			let c = Layout::from_size_align(4100 + 73, 8).unwrap();
			let pc = counter.alloc(c);
			assert!(!pc.is_null());
			assert_eq!(counter.end(held), 4173);
			counter.dealloc(pc, c);
			counter.dealloc(pre_ptr, pre);
		}
		assert_eq!(counter.live.0.load(std::sync::atomic::Ordering::Acquire), 0);
	}

	#[test]
	fn peak_counter_is_exact_under_concurrent_threads() {
		let counter = Arc::new(PeakCounter::new());
		let threads = 8;
		let bytes_per_thread = 4096;
		let held = counter.begin();
		let ready = Arc::new(Barrier::new(threads));
		let release = Arc::new(Barrier::new(threads));

		let handles: Vec<_> = (0..threads)
			.map(|_| {
				let counter = Arc::clone(&counter);
				let ready = Arc::clone(&ready);
				let release = Arc::clone(&release);
				thread::spawn(move || {
					let layout = Layout::from_size_align(bytes_per_thread, 8).unwrap();
					// SAFETY: valid non-zero layout allocated and deallocated once on `counter`.
					unsafe {
						let ptr = counter.alloc(layout);
						assert!(!ptr.is_null());
						// All threads hold their block simultaneously, guaranteeing exact peak.
						ready.wait();
						release.wait();
						counter.dealloc(ptr, layout);
					}
				})
			})
			.collect();
		for handle in handles {
			handle.join().unwrap();
		}
		assert_eq!(counter.end(held), threads * bytes_per_thread);
		assert_eq!(counter.live.0.load(std::sync::atomic::Ordering::Acquire), 0);
	}
}
