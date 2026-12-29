//! What the unit tests and the integration suites both read a verdict by.

use klaw::{Error, Machine, Report, Trace, Violation};

/// The violation `result` must be.
pub fn violation<M: Machine>(result: Result<Report<Trace<M>>, Error<Trace<M>>>) -> Violation<Trace<M>> {
	match result {
		Ok(_) => panic!("passed instead of breaking a rule"),
		Err(error) => error.into_violation().expect("a broken rule, not a bound or a goal"),
	}
}
