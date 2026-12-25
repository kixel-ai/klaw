// Appended by klaw's history baseline (bench/history-baseline/run.py) after retained.rs, with
// `MODEL` naming the model.

/// [`MODEL`] as klaw's history search takes it: the root model, whose configuration every call
/// reads, while klaw keeps the history.
#[derive(Debug)]
pub struct Replayed(MODEL);

impl Replayed {
	pub fn new(model: MODEL) -> Self {
		assert!(model.ops.is_empty(), "a root model");
		Self(model)
	}

	/// The model at `history`, which offers and takes calls as the graph variants do.
	fn at(&self, history: &[Op]) -> MODEL {
		MODEL {
			ops: history.to_vec(),
			..self.0.clone()
		}
	}
}

// MoQ at the pinned revision names its klaw dependency `kla`.
impl kla::History for Replayed {
	type Event = Op;
	type Observation = Observation;

	fn events(&self, history: &[Op], _: &Observation, out: &mut Vec<Op>) {
		self.at(history).events(out);
	}

	fn replay(&self, history: &[Op], _: &mut kla::ReplayCx) -> Result<Observation, Disabled> {
		match history.split_last() {
			// Counted as an attempt to extend the shorter history, as `step` counts it.
			Some((&op, before)) => self.at(before).attempt(op),
			None => replay(history).ok_or(Disabled),
		}
	}

	fn invariant(&self, observation: &Observation) -> Result<(), &'static str> {
		self.0.rules(observation)
	}
}
