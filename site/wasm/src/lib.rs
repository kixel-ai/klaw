//! The live models of <https://klaw.kixel.me>, run by klaw itself in a Web Worker.
//!
//! [`run`] takes a request such as `model=moq&variant=buggy&check=safety`, searches that model
//! while telling its [`Host`] how far it is, and returns the result as `klaw.trace.v1`.
//! [`catalog::json`] lists the models and what a request may choose. On WASM, the `abi` module
//! exports both to `site/worker.js`; elsewhere this is a plain library, so the tests run natively.

#[cfg(target_arch = "wasm32")]
mod abi;
pub mod buffer;
pub mod catalog;
mod driver;
mod models;

pub use driver::{Host, Phase, Tick};

/// Search the model that `request` names, returning the result as `klaw.trace.v1`, or what is
/// wrong with the request.
pub fn run(request: &str, host: &mut dyn Host) -> Result<String, String> {
	let request = catalog::Request::parse(request)?;
	let driver = driver::Driver::new(host);
	Ok((request.model.run)(&request, &driver))
}

#[cfg(test)]
mod test;
