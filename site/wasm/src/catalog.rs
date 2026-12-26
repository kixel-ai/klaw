//! The models, what may be chosen of each, and the requests that choose it.

use std::fmt::Write as _;

use crate::driver::Driver;
use crate::models;

/// A model the page offers.
pub struct Model {
	/// Its name in a request, and of its source file.
	pub id: &'static str,
	/// Its name on the page.
	pub title: &'static str,
	/// What it models and which rule is at stake.
	pub about: &'static str,
	/// What the marked line gets wrong.
	pub bug: &'static str,
	/// What the marked line does once fixed.
	pub fix: &'static str,
	/// What a search counts.
	pub unit: &'static str,
	/// What else may be chosen.
	pub knobs: &'static [Knob],
	pub(crate) run: fn(&Request, &Driver<'_>) -> String,
}

/// A setting of a model, whose first option is the default.
pub struct Knob {
	/// Its name in a request.
	pub id: &'static str,
	/// Its name on the page.
	pub label: &'static str,
	/// The values it takes.
	pub options: &'static [Choice],
	/// The other settings, as `(id, value)`, without which this one does nothing.
	pub when: &'static [(&'static str, &'static str)],
}

/// A value of a [`Knob`].
pub struct Choice {
	/// Its name in a request.
	pub value: &'static str,
	/// Its name on the page.
	pub label: &'static str,
	/// How long a search may run, where the page's own limit is too short.
	pub budget_ms: Option<u32>,
	/// The code it runs, where that is not the model's own.
	pub shows: Option<Shown>,
}

/// Code to show in place of a model's own.
pub struct Shown {
	/// The name its `site:start` marker gives it.
	pub code: &'static str,
	/// What its marked line gets wrong.
	pub bug: &'static str,
	/// What its marked line does once fixed.
	pub fix: &'static str,
}

impl Choice {
	pub(crate) const fn new(value: &'static str, label: &'static str) -> Self {
		Self {
			value,
			label,
			budget_ms: None,
			shows: None,
		}
	}

	pub(crate) const fn budget_ms(self, budget_ms: u32) -> Self {
		Self {
			budget_ms: Some(budget_ms),
			..self
		}
	}

	pub(crate) const fn shows(self, shown: Shown) -> Self {
		Self {
			shows: Some(shown),
			..self
		}
	}
}

/// Every model, in the page's order.
pub const MODELS: [&Model; 5] = [
	&models::moq::MODEL,
	&models::two_phase::MODEL,
	&models::ring::MODEL,
	&models::raft::MODEL,
	&models::semaphore::MODEL,
];

/// A model with every setting chosen.
pub(crate) struct Request {
	pub(crate) model: &'static Model,
	/// Whether the marked line is fixed.
	pub(crate) fixed: bool,
	/// The value of each of the model's knobs.
	values: Vec<&'static str>,
}

impl Request {
	/// Read `model=ID&variant=buggy|fixed&KNOB=VALUE...`, where all but the model may be left out.
	pub(crate) fn parse(request: &str) -> Result<Self, String> {
		let mut pairs = Vec::new();
		for pair in request.split('&') {
			let (key, value) = pair.split_once('=').ok_or_else(|| format!("{pair:?} has no `=`"))?;
			if pairs.iter().any(|&(other, _)| other == key) {
				return Err(format!("{key:?} is given twice"));
			}
			pairs.push((key, value));
		}
		let mut take = |key| {
			let at = pairs.iter().position(|&(other, _)| other == key)?;
			Some(pairs.swap_remove(at).1)
		};

		let id = take("model").ok_or("no model is given")?;
		let model = *MODELS
			.iter()
			.find(|model| model.id == id)
			.ok_or_else(|| format!("there is no model {id:?}"))?;
		let fixed = match take("variant") {
			None | Some("buggy") => false,
			Some("fixed") => true,
			Some(other) => return Err(format!("there is no variant {other:?}")),
		};
		let mut values = Vec::new();
		for knob in model.knobs {
			let choice = match take(knob.id) {
				None => &knob.options[0],
				Some(value) => knob
					.options
					.iter()
					.find(|choice| choice.value == value)
					.ok_or_else(|| format!("{value:?} is no value of {:?}", knob.id))?,
			};
			values.push(choice.value);
		}
		match pairs.first() {
			Some((key, _)) => Err(format!("{id:?} has no setting {key:?}")),
			None => Ok(Self { model, fixed, values }),
		}
	}

	/// The value of `knob`, which the model must have.
	pub(crate) fn get(&self, knob: &str) -> &'static str {
		let at = self.model.knobs.iter().position(|other| other.id == knob);
		self.values[at.expect("a model reads only its own knobs")]
	}

	/// The value of `knob`, whose every option is a number.
	pub(crate) fn number(&self, knob: &str) -> u8 {
		self.get(knob).parse().expect("every option is a number")
	}
}

/// [`MODELS`] as JSON, for the page to build its controls from.
pub fn json() -> String {
	let mut out = String::from("[");
	for (i, model) in MODELS.iter().enumerate() {
		let texts = [
			("id", model.id),
			("title", model.title),
			("about", model.about),
			("bug", model.bug),
			("fix", model.fix),
			("unit", model.unit),
		];
		out.push_str(if i > 0 { ",{" } else { "{" });
		for (key, text) in texts {
			member(&mut out, key, text);
			out.push(',');
		}
		out.push_str("\"knobs\":[");
		for (i, knob) in model.knobs.iter().enumerate() {
			out.push_str(if i > 0 { ",{" } else { "{" });
			member(&mut out, "id", knob.id);
			out.push(',');
			member(&mut out, "label", knob.label);
			out.push_str(",\"when\":{");
			for (i, (key, value)) in knob.when.iter().enumerate() {
				if i > 0 {
					out.push(',');
				}
				member(&mut out, key, value);
			}
			out.push_str("},\"options\":[");
			for (i, choice) in knob.options.iter().enumerate() {
				out.push_str(if i > 0 { ",{" } else { "{" });
				member(&mut out, "value", choice.value);
				out.push(',');
				member(&mut out, "label", choice.label);
				if let Some(budget_ms) = choice.budget_ms {
					write!(out, ",\"budget_ms\":{budget_ms}").expect("a string takes every write");
				}
				if let Some(shown) = &choice.shows {
					out.push_str(",\"shows\":{");
					for (i, (key, text)) in [("code", shown.code), ("bug", shown.bug), ("fix", shown.fix)]
						.iter()
						.enumerate()
					{
						if i > 0 {
							out.push(',');
						}
						member(&mut out, key, text);
					}
					out.push('}');
				}
				out.push('}');
			}
			out.push_str("]}");
		}
		out.push_str("]}");
	}
	out.push(']');
	out
}

/// Write `"key":"text"`. The text is this crate's own, and the tests check that none needs an
/// escape.
fn member(out: &mut String, key: &str, text: &str) {
	write!(out, "\"{key}\":\"{text}\"").expect("a string takes every write");
}
