//! The state graph of a liveness search, with what each property reads of it, none of it
//! generic over the machine. What the search and the analysis call for each edge is inlined, as
//! codegen units would otherwise part it from them. A dev build optimizing only this crate keeps
//! out of line what the search, compiled unoptimized with the machine, calls for each edge.

use std::collections::HashMap;
use std::ops::Range;

use super::store::{Chunks, Offsets, Packed};

/// The most states a graph holds, so each index, one past each, and one more fit in a `u32`.
pub(super) const MOST: usize = u32::MAX as usize - 1;
/// What a search panics with on reaching a new state past [`MOST`].
pub(super) const OVERFLOW: &str = "more than 2^32 - 2 states in a liveness check";

/// # Panics
///
/// If a graph may not hold a state numbered `index`.
pub(super) fn admit(index: usize) {
	assert!(index < MOST, "{OVERFLOW}");
}

/// The label at `index`, counted from one.
#[inline]
fn nth(index: usize) -> u32 {
	u32::try_from(index + 1).expect("fewer than 2^32 - 1 classes and sets of them")
}

/// The classes each label but zero, which names none, stands for. Edges taking the same classes
/// share one. Its labels depend only on the order they are first asked for in.
pub(super) struct Sets {
	/// Those each label names, ascending, or empty while no edge takes two, as each label is then
	/// the class it names.
	sets: Vec<Box<[usize]>>,
	/// Each of `sets` by its classes.
	numbers: HashMap<Box<[usize]>, u32>,
}

impl Sets {
	pub(super) fn new() -> Self {
		Self {
			sets: Vec::new(),
			numbers: HashMap::new(),
		}
	}

	/// The label naming `classes`, which ascend and are all below `met`, how many are known so far.
	#[inline]
	pub(super) fn label(&mut self, classes: &[usize], met: usize) -> u32 {
		match classes {
			[] => 0,
			&[class] if self.sets.is_empty() => nth(class),
			_ => self.set(classes, met),
		}
	}

	/// The label naming `classes`, added on first sight.
	#[inline(never)]
	fn set(&mut self, classes: &[usize], met: usize) -> u32 {
		debug_assert!(classes.is_sorted_by(|a, b| a < b), "a set of classes");
		if self.sets.is_empty() {
			// Every label so far is the class it names.
			for class in 0..met {
				self.sets.push([class].into());
				self.numbers.insert([class].into(), nth(class));
			}
		}
		if let Some(&label) = self.numbers.get(classes) {
			return label;
		}
		let label = nth(self.sets.len());
		self.sets.push(classes.into());
		self.numbers.insert(classes.into(), label);
		label
	}

	/// The classes `label` names, ascending.
	#[inline]
	pub(super) fn classes(&self, label: u32) -> impl Iterator<Item = usize> + '_ {
		let index = label.checked_sub(1).map(|index| index as usize);
		let (one, set) = match index {
			Some(index) if !self.sets.is_empty() => (None, &*self.sets[index]),
			class => (class, &[][..]),
		};
		one.into_iter().chain(set.iter().copied())
	}

	/// How many sets its labels name, or zero while each names a class.
	#[cfg(test)]
	pub(super) fn len(&self) -> usize {
		self.sets.len()
	}

	/// Precompute a 64-bit class bitmask for every possible label when there are at most 64
	/// classes, returning `(strong_mask, label_masks)` or `None` if more than 64 classes exist.
	pub(super) fn masks(&self, strong: &[bool]) -> Option<(u64, Vec<u64>)> {
		if strong.len() > 64 {
			return None;
		}
		let mut strong_mask = 0u64;
		for (c, &is_strong) in strong.iter().enumerate() {
			if is_strong {
				strong_mask |= 1u64 << c;
			}
		}
		let masks = if self.sets.is_empty() {
			let mut masks = Vec::with_capacity(strong.len() + 1);
			masks.push(0);
			for c in 0..strong.len() {
				masks.push(1u64 << c);
			}
			masks
		} else {
			let mut masks = Vec::with_capacity(self.sets.len() + 1);
			masks.push(0);
			for set in &self.sets {
				let mut mask = 0u64;
				for &c in set {
					mask |= 1u64 << c;
				}
				masks.push(mask);
			}
			masks
		};
		Some((strong_mask, masks))
	}
}

/// States by index, in visiting order, and their steps to other states, in event order. A
/// step leads back to its own state where a quotient merges the two it is between.
pub(super) struct StateGraph {
	/// Each state's first edge, then the end of the last state's.
	pub(super) offsets: Offsets,
	/// The state each edge leads to.
	pub(super) to: Chunks<u32>,
	/// Each edge's label, counted from one, or zero where it takes no class.
	pub(super) labels: Packed,
	/// What each label names.
	pub(super) sets: Sets,
	/// Whether each class is strongly fair.
	pub(super) strong: Vec<bool>,
	/// Per property, per state: bit 0 its first predicate, bit 1 its second, bit 2 its third.
	pub(super) marks: Vec<Packed>,
	/// Per property, per edge: whether its step predicate holds; empty for state properties.
	pub(super) steps: Vec<Packed>,
}

impl StateGraph {
	pub(super) fn new(properties: usize) -> Self {
		Self {
			offsets: Offsets::new(),
			to: Chunks::new(),
			labels: Packed::new(),
			sets: Sets::new(),
			strong: Vec::new(),
			marks: (0..properties).map(|_| Packed::new()).collect(),
			steps: (0..properties).map(|_| Packed::new()).collect(),
		}
	}

	/// Begin the next state, whose edges follow.
	#[cfg_attr(not(debug_assertions), inline)]
	#[cfg_attr(debug_assertions, inline(never))]
	pub(super) fn state(&mut self) {
		self.offsets.push(self.to.len());
	}

	/// Add an edge of the last state begun, taking `classes`, which ascend and are all in
	/// [`strong`](Self::strong).
	#[cfg_attr(not(debug_assertions), inline)]
	#[cfg_attr(debug_assertions, inline(never))]
	pub(super) fn edge(&mut self, to: u32, classes: &[usize]) {
		self.to.push(to);
		let label = self.sets.label(classes, self.strong.len());
		self.labels.push(label);
	}

	/// End the last state's edges, after which the graph is only read.
	pub(super) fn end(&mut self) {
		self.offsets.push(self.to.len());
	}

	#[cfg(test)]
	/// The first edge of `state`, or past the last's once ended.
	#[inline]
	pub(super) fn first(&self, state: usize) -> usize {
		self.offsets.get(state)
	}

	/// How many states it holds, once ended.
	#[inline]
	pub(super) fn len(&self) -> usize {
		self.offsets.len() - 1
	}

	/// How many states have begun.
	#[inline]
	pub(super) fn begun(&self) -> usize {
		self.offsets.len()
	}

	pub(super) fn states(&self) -> Range<u32> {
		0..u32::try_from(self.len()).expect("a state index fits in u32")
	}

	#[inline]
	pub(super) fn out(&self, state: u32) -> Range<usize> {
		self.offsets.get(state as usize)..self.offsets.get(state as usize + 1)
	}

	#[inline]
	pub(super) fn to(&self, edge: usize) -> u32 {
		*self.to.get(edge)
	}

	/// The classes `edge` takes, ascending.
	#[inline]
	pub(super) fn classes(&self, edge: usize) -> impl Iterator<Item = usize> + '_ {
		self.sets.classes(self.labels.get(edge))
	}

	/// Whether `edge` takes any class.
	#[inline]
	pub(super) fn has_classes(&self, edge: usize) -> bool {
		self.labels.get(edge) != 0
	}

	/// Whether `edge` takes `class`.
	#[inline]
	pub(super) fn takes(&self, edge: usize, class: usize) -> bool {
		self.classes(edge).any(|c| c == class)
	}

	/// Whether the step predicate of `property`, which has one, holds on `edge`.
	pub(super) fn holds(&self, property: usize, edge: usize) -> bool {
		self.steps[property].get(edge) == 1
	}

	pub(super) fn enables(&self, state: u32, class: usize) -> bool {
		self.out(state).any(|e| self.takes(e, class))
	}
}
