//! Named goals share the rule search. Only a complete pass can establish absence.

use std::fmt;
use std::sync::OnceLock;

use super::*;

/// A shortest path to a named goal.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Witness<W> {
	/// The registered name.
	pub name: &'static str,
	/// The first shortest trace or event sequence in offer order.
	pub path: W,
}

/// Every goal was reached and every rule passed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage<W> {
	/// Counts from the complete search, excluding witness reconstruction.
	pub stats: Stats,
	/// One shortest witness per goal in registration order.
	pub witnesses: Vec<Witness<W>>,
}

impl<W> Coverage<W> {
	/// Look up a path by goal name.
	pub fn witness(&self, name: &str) -> Option<&W> {
		self.witnesses.iter().find(|w| w.name == name).map(|w| &w.path)
	}
}

/// A complete search passed all rules but missed goals.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Uncovered<W> {
	/// Counts from the complete search.
	pub stats: Stats,
	/// All missing goal names in registration order.
	pub missing: Vec<&'static str>,
	/// Shortest witnesses for goals reached, in registration order.
	pub reached: Vec<Witness<W>>,
}

impl<W> fmt::Display for Uncovered<W> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "uncovered goals {:?} after {:?}", self.missing, self.stats)
	}
}

/// The same text as `Display`.
impl<W> fmt::Debug for Uncovered<W> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl<W> std::error::Error for Uncovered<W> {}

/// Named predicates registered by a covered search.
pub struct Goals<P: ?Sized>(Vec<(&'static str, Box<P>)>);

impl<P: ?Sized> From<()> for Goals<P> {
	fn from(_: ()) -> Self {
		Self(Vec::new())
	}
}

impl<P: ?Sized> Goals<P> {
	pub(crate) fn add(mut self, name: &'static str, pred: Box<P>) -> Self {
		assert!(
			!self.0.iter().any(|(n, _)| *n == name),
			"duplicate coverage goal {name:?}"
		);
		self.0.push((name, pred));
		self
	}

	pub(crate) fn answers(&self, evaluate: impl Fn(&P) -> bool) -> Vec<(&'static str, bool)> {
		self.0.iter().map(|(name, p)| (*name, evaluate(p))).collect()
	}

	pub(crate) fn named(&self) -> impl Iterator<Item = (&'static str, &P)> {
		self.0.iter().map(|(name, p)| (*name, &**p))
	}

	pub(crate) fn hits<T>(&self) -> Vec<Option<T>> {
		self.0.iter().map(|_| None).collect()
	}

	pub(crate) fn observe<T>(&self, hits: &mut [Option<T>], mut hit: impl FnMut(&P) -> Option<T>) {
		for ((_, pred), slot) in self.0.iter().zip(hits) {
			if slot.is_none() {
				*slot = hit(pred);
			}
		}
	}

	pub(crate) fn finish<W>(&self, stats: Stats, hits: Vec<Option<W>>) -> Result<Coverage<W>, Error<W>> {
		let mut missing = Vec::new();
		let mut reached = Vec::new();
		for (&(name, _), hit) in self.0.iter().zip(hits) {
			match hit {
				Some(path) => reached.push(Witness { name, path }),
				None => missing.push(name),
			}
		}
		if missing.is_empty() {
			Ok(Coverage {
				stats,
				witnesses: reached,
			})
		} else {
			Err(Error::Uncovered(Box::new(Uncovered {
				stats,
				missing,
				reached,
			})))
		}
	}
}

/// Use as the goal type in a helper returning a [`Checker`] configured with [`Checker::cover`].
pub type StateGoals<'a, M> = Goals<dyn Fn(&M, bool) -> bool + Sync + 'a>;

impl<M, S, C, G> Checker<M, S, C, G> {
	/// Require a shortest witness for a state predicate, also told whether the state is quiet.
	/// Predicates must be deterministic and agree on states sharing a key.
	/// Predicates require `Sync` even on one thread so [`threads`](Checker::threads) can follow registration.
	/// A broken rule or exceeded bound takes precedence over missing goals.
	///
	/// # Panics
	///
	/// Registering the same name twice panics.
	pub fn cover<'a>(
		self,
		name: &'static str,
		pred: impl Fn(&M, bool) -> bool + Sync + 'a,
	) -> Checker<M, S, C, StateGoals<'a, M>>
	where
		G: Into<StateGoals<'a, M>>,
	{
		Checker {
			goals: self.goals.into().add(name, Box::new(pred)),
			init: self.init,
			bounds: self.bounds,
			fingerprint: self.fingerprint,
			audit: self.audit,
			searches: self.searches,
			canonical: self.canonical,
		}
	}
}

impl<M: Explore, C: Canonical<M>> Checker<M, Full, C, StateGoals<'_, M>> {
	/// Check the rules and require every registered goal.
	/// After a pass, one serial replay keeps parent records through the deepest first hit.
	///
	/// # Panics
	///
	/// As for plain [`check`](Checker::check), or if witness replay disagrees with the first pass.
	pub fn check(self) -> Result<Coverage<Trace<M>>, Error<Trace<M>>> {
		self.coverage(|observe| self.safety(observe))
	}
}

impl<M: Explore + Send + Sync, C: Canonical<M> + Sync> Checker<M, Safety, C, StateGoals<'_, M>>
where
	C::Key: Send,
{
	/// Check the rules on several threads and require every registered goal.
	/// After a pass, one serial replay keeps parent records through the deepest first hit.
	///
	/// # Panics
	///
	/// As for plain [`check`](Checker::check), or if witness replay disagrees with the first pass.
	pub fn check(self) -> Result<Coverage<Trace<M>>, Error<Trace<M>>> {
		self.coverage(|observe| self.safety(observe))
	}
}

type Observer<'a, M> = dyn Fn(&M, bool, usize) + Sync + 'a;

impl<M: Explore, S, C: Canonical<M>> Checker<M, S, C, StateGoals<'_, M>> {
	fn coverage(
		&self,
		run: impl FnOnce(&Observer<'_, M>) -> Result<Stats, Error<Trace<M>>>,
	) -> Result<Coverage<Trace<M>>, Error<Trace<M>>> {
		self.validate(true, |s, q| self.goals.answers(|p| p(s, q)), None);
		// Even parallel workers finish a whole level before any deeper state is expanded.
		let depths: Vec<_> = self.goals.0.iter().map(|_| OnceLock::new()).collect();
		let goals = &self.goals;
		let stats = run(&|state, quiet, depth| {
			for ((_, pred), hit) in goals.0.iter().zip(&depths) {
				if hit.get().is_none() && pred(state, quiet) {
					let _ = hit.set(depth);
				}
			}
		})?;
		let mut hits = goals.hits();
		let mut nodes = Vec::new();
		if let Some(last) = depths.iter().filter_map(OnceLock::get).max() {
			let collect = |state: &M, quiet, depth, index| {
				for (((_, pred), expected), slot) in goals.0.iter().zip(&depths).zip(&mut hits) {
					if expected.get() == Some(&depth) && slot.is_none() && pred(state, quiet) {
						*slot = Some(End {
							index,
							state: state.clone(),
							last: None,
						});
					}
				}
				false
			};
			let run = self.run(Find).until(ReplayLimit::Coverage(*last));
			let done = matching!(self.fingerprint, K => {
				run.search(collect, &mut Visited::<C::Key, K>::default(), &mut nodes)
			});
			assert!(
				matches!(done, Search::Done(_)),
				"coverage replay exceeded a bound after a complete pass"
			);
			for (((name, _), depth), hit) in goals.0.iter().zip(&depths).zip(&hits) {
				assert_eq!(
					depth.get().is_some(),
					hit.is_some(),
					"coverage changed for {name:?} during replay: check determinism and whether the goal agrees on states sharing a key"
				);
			}
		}
		goals.traces(&self.init, stats, &nodes, hits)
	}
}

impl<M: Explore> StateGoals<'_, M> {
	fn traces(
		&self,
		init: &M,
		stats: Stats,
		nodes: &[Node],
		hits: Vec<Option<End<M>>>,
	) -> Result<Coverage<Trace<M>>, Error<Trace<M>>> {
		let paths = hits
			.into_iter()
			.map(|hit| hit.map(|end| trace(init, nodes, end)))
			.collect();
		self.finish(stats, paths)
	}
}

impl<M: Fair, C: LiveCanonical<M>> Checker<M, Full, C, StateGoals<'_, M>> {
	/// Check safety and liveness before reporting coverage from the same graph.
	///
	/// # Panics
	///
	/// As for plain [`live`](Checker::live).
	pub fn live(self, properties: &[Property<'_, M>]) -> Result<Coverage<Trace<M>>, Error<Trace<M>>> {
		self.validate_live(properties, |s, q| self.goals.answers(|p| p(s, q)));
		let mut hits = self.goals.hits();
		let (stats, nodes) = self.run_live(properties, |state, quiet, _, index| {
			self.goals.observe(&mut hits, |pred| {
				pred(state, quiet).then(|| End {
					index,
					state: state.clone(),
					last: None,
				})
			});
			false
		})?;
		self.goals.traces(&self.init, stats, &nodes, hits)
	}
}
