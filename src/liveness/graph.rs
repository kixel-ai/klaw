//! The state graph of a liveness search, with what each property reads of it, none of it
//! generic over the machine. What the search and the analysis call for each edge is inlined, as
//! codegen units would otherwise part it from them.

use std::ops::Range;

use super::store::{Chunks, Offsets, Packed};

/// The most states a graph holds, so each index, one past each, and one more fit in a `u32`.
pub(super) const MOST: usize = u32::MAX as usize - 1;

/// # Panics
///
/// If a graph may not hold a state numbered `index`.
pub(super) fn admit(index: usize) {
	assert!(index < MOST, "more than 2^32 - 2 states in a liveness check");
}

/// States by index, in visiting order, and their steps to other states, in event order. A
/// step leads back to its own state where a quotient merges the two it is between.
pub(super) struct StateGraph {
	/// Each state's first edge, then the end of the last state's.
	pub(super) offsets: Offsets,
	/// The state each edge leads to.
	pub(super) to: Chunks<u32>,
	/// The class each edge takes, counted from one, or zero.
	pub(super) classes: Packed,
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
			classes: Packed::new(),
			strong: Vec::new(),
			marks: (0..properties).map(|_| Packed::new()).collect(),
			steps: (0..properties).map(|_| Packed::new()).collect(),
		}
	}

	/// Begin the next state, whose edges follow.
	#[inline]
	pub(super) fn state(&mut self) {
		self.offsets.push(self.to.len());
	}

	/// Add an edge of the last state begun.
	#[inline]
	pub(super) fn edge(&mut self, to: u32, class: Option<usize>) {
		self.to.push(to);
		self.take(class);
	}

	/// Add the class of the next edge without one.
	#[inline]
	pub(super) fn take(&mut self, class: Option<usize>) {
		self.classes
			.push(class.map_or(0, |c| u32::try_from(c + 1).expect("fewer than 2^32 classes")));
	}

	/// End the last state's edges, after which the graph is only read.
	pub(super) fn end(&mut self) {
		self.offsets.push(self.to.len());
	}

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

	/// The class `edge` takes, if fair.
	#[inline]
	pub(super) fn class(&self, edge: usize) -> Option<usize> {
		self.classes.get(edge).checked_sub(1).map(|c| c as usize)
	}

	/// Whether the step predicate of `property`, which has one, holds on `edge`.
	pub(super) fn holds(&self, property: usize, edge: usize) -> bool {
		self.steps[property].get(edge) == 1
	}

	pub(super) fn enables(&self, state: u32, class: usize) -> bool {
		self.out(state).any(|e| self.class(e) == Some(class))
	}
}
