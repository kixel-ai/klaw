//! Re-panicking from a model's code with what the search was evaluating, so a panic such as a
//! production `debug_assert!` names the events that reach it.

use std::any::Any;
use std::fmt;
use std::panic::{self, AssertUnwindSafe};

/// The model's code a search runs to tell its states apart.
pub(crate) const MATCHING: &str = "`Hash` or `Eq`";

/// What a panic carried.
pub(crate) type Payload = Box<dyn Any + Send>;

/// Run `f`, re-panicking with `context` if it panics.
pub(crate) fn blame<T>(f: impl FnOnce() -> T, context: impl FnOnce() -> String) -> T {
	// The search is abandoned once `f` panics, so nothing it left half-updated is observed.
	panic::catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|payload| repanic(payload, context()))
}

/// Panic again with `context` before `payload`'s message. A payload that is not a string is
/// resumed unchanged, so a caller can still downcast it, after printing `context` to stderr.
pub(crate) fn repanic(payload: Payload, context: impl fmt::Display) -> ! {
	let message = match payload.downcast_ref::<&'static str>() {
		Some(message) => Some(*message),
		None => payload.downcast_ref::<String>().map(String::as_str),
	};
	match message {
		Some(message) => panic!("{context}: {message}"),
		None => {
			eprintln!("{context}");
			panic::resume_unwind(payload)
		}
	}
}

/// A model callback's panic context: `what`, the callback, panicked after `events`, on `event` if stepping.
pub(crate) fn context(what: impl fmt::Display, events: &dyn fmt::Debug, event: Option<&dyn fmt::Debug>) -> String {
	match event {
		Some(event) => format!("klaw: {what} panicked on {event:?} after events {events:?}"),
		None => format!("klaw: {what} panicked after events {events:?}"),
	}
}
