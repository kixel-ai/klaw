//! The models offered by the playground and the requests that choose them.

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
	pub(crate) run: fn(bool, &Driver<'_>) -> String,
}

/// Every model, in the page's order.
pub const MODELS: [&Model; 3] = [&models::moq::MODEL, &models::ring::MODEL, &models::semaphore::MODEL];

/// The selected model and variant.
pub(crate) struct Request {
	pub(crate) model: &'static Model,
	/// Whether the marked line is fixed.
	pub(crate) fixed: bool,
}

impl Request {
	/// Read `model=ID&variant=buggy|fixed`.
	pub(crate) fn parse(request: &str) -> Result<Self, String> {
		let (id, variant) = request
			.strip_prefix("model=")
			.and_then(|rest| rest.split_once("&variant="))
			.ok_or("expected model=ID&variant=buggy|fixed")?;
		let model = *MODELS
			.iter()
			.find(|model| model.id == id)
			.ok_or_else(|| format!("there is no model {id:?}"))?;
		let fixed = match variant {
			"buggy" => false,
			"fixed" => true,
			_ => return Err(format!("there is no variant {variant:?}")),
		};
		Ok(Self { model, fixed })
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
		for (index, (key, text)) in texts.into_iter().enumerate() {
			if index > 0 {
				out.push(',');
			}
			// The catalog test checks that none of our strings needs escaping.
			write!(out, "\"{key}\":\"{text}\"").expect("a string takes every write");
		}
		out.push('}');
	}
	out.push(']');
	out
}
