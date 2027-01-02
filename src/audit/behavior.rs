//! What a reduction must preserve, and how to explain the first disagreement.

use super::*;

/// What an audit compares of the states sharing a key.
pub(super) struct Behavior<E> {
	pub(super) invariant: Verdict,
	/// Whether the state may stop, or `None` where an event is enabled or a broken invariant left
	/// that unasked.
	pub(super) quiet: Option<Verdict>,
	/// The first event enabled, which only an explanation reads.
	pub(super) enabled: Option<E>,
	pub(super) goals: Answers,
	/// What each liveness property marks the state.
	pub(super) marks: Vec<u32>,
	/// How many events the state refuses, which a symmetry keeps but a bisimulation need not, so
	/// zero for a quotient.
	pub(super) refused: usize,
	/// How many steps are alike, which a bisimulation need not keep either, so one for a quotient,
	/// and the first event taking one, which only an explanation reads.
	pub(super) successors: HashMap<Successor, Example<E>>,
}

/// A witness for a class of equivalent steps. Keep the concrete target's
/// index when available so explanations use its events, even if another
/// path reached its key first.
pub(super) struct Example<E> {
	pub(super) count: usize,
	pub(super) event: E,
	pub(super) target: Option<usize>,
}

/// What an audit compares of a step.
#[derive(PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Successor {
	/// The number of the key it leads to, which an explanation can name without `Debug`.
	pub(super) key: usize,
	pub(super) verdict: Verdict,
	/// None where the step breaks a rule or leads to a broken invariant, so that no goal is asked.
	pub(super) goals: Answers,
	pub(super) observed: Option<Observed>,
}

/// What a liveness search reads of a step into another state.
#[derive(PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Observed {
	/// The classes it takes, ascending, numbered as first seen, since `Debug` need not tell two
	/// apart, each with whether it is strongly fair and its name.
	pub(super) classes: Vec<(usize, bool, String)>,
	/// What each property's step predicate, if it has one, says of it.
	pub(super) holds: Vec<Option<bool>>,
}

impl<E> PartialEq for Behavior<E> {
	fn eq(&self, other: &Self) -> bool {
		let count = |behavior: &Self, step| behavior.successors.get(step).map(|example| example.count);
		self.invariant == other.invariant
			&& self.quiet == other.quiet
			&& self.goals == other.goals
			&& self.marks == other.marks
			&& self.refused == other.refused
			&& self.successors.len() == other.successors.len()
			&& (self.successors.iter()).all(|(step, example)| count(other, step) == Some(example.count))
	}
}

/// How to name what two [`Behavior`]s compare.
pub(super) struct Names<'n> {
	/// The events to each state compared.
	pub(super) at: [&'n str; 2],
	/// Each property's.
	pub(super) properties: Vec<&'n str>,
	/// The goals' names.
	pub(super) goals: Vec<&'n str>,
	/// Whether to say how many steps are alike, or only whether any is.
	pub(super) counts: bool,
	/// The events first leading to the key of a number.
	pub(super) key: &'n dyn Fn(usize) -> String,
}

impl Names<'_> {
	/// The first way that two unequal behaviors differ: what the states themselves answer, before
	/// what their steps do.
	pub(super) fn explain<E: fmt::Debug>(&self, first: &Behavior<E>, second: &Behavior<E>) -> String {
		let both = [first, second];
		if first.invariant != second.invariant {
			return format!("invariant: {:?} vs {:?}", first.invariant, second.invariant);
		}
		if first.quiet != second.quiet {
			if let (Some(first), Some(second)) = (&first.quiet, &second.quiet) {
				return format!("quiet: {first:?} vs {second:?}");
			}
			let [first, second] = both.map(|behavior| match &behavior.enabled {
				Some(event) => format!("{event:?} is enabled"),
				None => "no event is enabled".to_owned(),
			});
			return format!("quiet: {first} vs {second}");
		}
		if first.goals != second.goals {
			let answers = self.goals.iter().zip(first.goals.iter().zip(&second.goals));
			return differing(answers, |(name, (a, b))| {
				(a != b).then(|| format!("goal {name:?}: {a} vs {b}"))
			});
		}
		if first.marks != second.marks {
			let marks = self.properties.iter().zip(first.marks.iter().zip(&second.marks));
			return differing(marks, |(name, (a, b))| {
				(a != b).then(|| format!("property {name:?}: its state predicates disagree"))
			});
		}
		if first.refused != second.refused {
			return format!("refused events: {} vs {}", first.refused, second.refused);
		}
		// The least step that each state takes more often than the other.
		let more = [(first, second), (second, first)].map(|(behavior, other)| {
			let alike = |step| other.successors.get(step).map_or(0, |example| example.count);
			(behavior.successors.iter())
				.filter(|(step, example)| example.count > alike(step))
				.min_by_key(|(step, _)| *step)
		});
		let told = |numbered| more.map(|step| step.map(|(step, _)| self.step(step, numbered)));
		let details = match told(false) {
			// Classes that `Debug` alike.
			[Some(a), Some(b)] if a == b => told(true),
			details => details,
		};
		let steps = more.into_iter().flatten().zip(details.into_iter().flatten());
		let steps = steps.map(|((step, example), details)| {
			let event = &example.event;
			let [a, b] = both.map(|behavior| match behavior.successors.get(step) {
				Some(example) if self.counts => example.count.to_string(),
				Some(_) => "some".to_owned(),
				None => "none".to_owned(),
			});
			let [here, there] = self.at;
			format!("steps like {event:?} {details}: {a} after {here} vs {b} after {there}")
		});
		steps.collect::<Vec<_>>().join("; ")
	}

	/// All that an audit compares of `step`, its classes numbered if `numbered`.
	fn step(&self, step: &Successor, numbered: bool) -> String {
		let Successor {
			key,
			verdict,
			goals,
			observed,
		} = step;
		let mut out = format!("into key {key} (first reached after {})", (self.key)(*key));
		match verdict {
			Ok(()) => out += ", breaking no rule",
			Err(rule) => out += &format!(", breaking {rule:?}"),
		}
		if !self.goals.is_empty() && goals.is_empty() {
			out += ", too broken to ask a goal";
		}
		for (name, holds) in self.goals.iter().zip(goals) {
			out += &format!(", goal {name:?} {holds}");
		}
		match observed {
			Some(Observed { classes, holds }) => {
				let classes = classes.iter().map(|(number, strong, name)| {
					let strength = if *strong { "Strong" } else { "Weak" };
					let number = if numbered { format!(" #{number}") } else { String::new() };
					format!("{strength}({name}){number}")
				});
				out += &format!(", fairness [{}]", classes.collect::<Vec<_>>().join(", "));
				for (name, holds) in self.properties.iter().zip(holds) {
					if let Some(holds) = holds {
						out += &format!(", property {name:?} {holds}");
					}
				}
			}
			None if !self.properties.is_empty() => out += ", which no property reads",
			None => {}
		}
		out
	}
}

/// What `explain` says of each of `items` that differ.
fn differing<T>(items: impl Iterator<Item = T>, explain: impl Fn(T) -> Option<String>) -> String {
	items.filter_map(explain).collect::<Vec<_>>().join(", ")
}
