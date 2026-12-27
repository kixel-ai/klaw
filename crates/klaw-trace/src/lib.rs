#![doc = include_str!("../README.md")]
#![deny(
	clippy::arithmetic_side_effects,
	clippy::await_holding_lock,
	clippy::expect_used,
	clippy::indexing_slicing,
	clippy::panic,
	clippy::undocumented_unsafe_blocks,
	clippy::unimplemented,
	clippy::unwrap_used
)]
#![cfg_attr(
	test,
	allow(
		clippy::arithmetic_side_effects,
		clippy::expect_used,
		clippy::indexing_slicing,
		clippy::panic,
		clippy::unwrap_used,
		reason = "a test fails by panicking"
	)
)]

mod debug;
mod diff;
mod export;
mod graph;
mod html;
mod json;
mod source;
mod summary;
pub mod tasks;
mod text;
mod validate;

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

pub use export::{Exporter, Flow};
pub use source::{Observed, Source};
pub use summary::Summary;
pub use text::Format;

/// The `format` of every document this version writes and reads.
pub const FORMAT: &str = "klaw.trace.v1";

/// Export a result, such as what a check returns, as `klaw.trace.v1`.
///
/// ```
/// let walk = klaw::walk(Light::Red);
/// let json = klaw_trace::to_json(&walk.trace());
/// assert!(json.contains(r#""state":{"debug":"Red","fields":{"$type":"Red"}}"#));
/// # use klaw::{Disabled, Machine, Step};
/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
/// # enum Light { Red }
/// # impl Machine for Light {
/// #     type Event = ();
/// #     fn events(&self, _: &mut Vec<()>) {}
/// #     fn step(&self, (): (), _: &mut Step<'_, Self>) -> Result<(), Disabled> { Err(Disabled) }
/// # }
/// ```
pub fn to_json<R: Source + ?Sized>(result: &R) -> String {
	Exporter::new(result).to_json()
}

/// [`to_json`] into a file, replacing any there.
pub fn write_json<R: Source + ?Sized>(path: impl AsRef<Path>, result: &R) -> io::Result<()> {
	Exporter::new(result).write_json(path)
}

/// [`to_json`] into the file that the environment variable `var` names, returning its path, or
/// do nothing where it is unset or empty. Call it in a test to keep a trace only on request.
pub fn save_if_env<R: Source + ?Sized>(var: impl AsRef<OsStr>, result: &R) -> io::Result<Option<PathBuf>> {
	Exporter::new(result).save_if_env(var)
}

/// Check that `json` is a whole `klaw.trace.v1` document whose parts agree.
pub fn validate(json: &str) -> Result<(), Invalid> {
	validate::read(json).map(drop)
}

/// Print the verdict and what each step of a `klaw.trace.v1` document changed.
pub fn format_diff(json: &str, format: Format) -> Result<String, Invalid> {
	text::format_diff(json, format)
}

/// Print a trace diff, optionally selecting one named witness.
pub fn format_diff_witness(json: &str, format: Format, witness: Option<&str>) -> Result<String, Invalid> {
	text::format_diff_witness(json, format, witness)
}

/// Print one step from the main path or a named witness.
pub fn format_step(json: &str, index: usize, format: Format, witness: Option<&str>) -> Result<String, Invalid> {
	text::format_step(json, index, format, witness)
}

/// Return one step from the main path or a named witness as JSON.
pub fn step_json(json: &str, index: usize, witness: Option<&str>) -> Result<String, Invalid> {
	text::step_json(json, index, witness)
}

/// Return the last step index from the main path or a named witness.
pub fn last_step(json: &str, witness: Option<&str>) -> Result<usize, Invalid> {
	text::last_step(json, witness)
}

/// Render a `klaw.trace.v1` document as one HTML page holding the viewer, which loads nothing.
pub fn render_html(json: &str) -> Result<String, Invalid> {
	html::render_html(json)
}

/// Why a document is not `klaw.trace.v1`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Invalid {
	/// Where, such as `steps[2].diff[0].path`, or the byte where it stops being JSON.
	pub at: String,
	/// What is wrong there.
	pub reason: Cow<'static, str>,
}

impl Invalid {
	fn new(at: impl Into<String>, reason: impl Into<Cow<'static, str>>) -> Self {
		Self {
			at: at.into(),
			reason: reason.into(),
		}
	}
}

impl fmt::Display for Invalid {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		// The reason may name a member of the document, which may be from anywhere.
		let reason = text::safe(&self.reason);
		match self.at.as_str() {
			"" => f.write_str(&reason),
			at => write!(f, "{at}: {reason}"),
		}
	}
}

impl std::error::Error for Invalid {}

#[cfg(test)]
mod test;
