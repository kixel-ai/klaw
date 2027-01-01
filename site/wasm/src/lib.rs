//! The live models of <https://klaw.kixel.me>, run by klaw itself in a Web Worker.
//!
//! [`run`] takes a request such as `model=moq&variant=buggy`, searches that model
//! with the worker’s clock, and returns the JSON that `site/site.js` renders.
//! [`catalog::json`] lists the models and what a request may choose. On WASM, the `abi` module
//! exports both to `site/worker.js`; elsewhere this is a plain library, so the tests run natively.

// Its tests need pointers as narrow as WASM's, which `just miri` interprets.
#[cfg(any(target_arch = "wasm32", all(test, target_pointer_width = "32")))]
mod abi;
pub mod buffer;
pub mod catalog;
mod driver;
mod models;
mod trace;

/// Search the model that `request` names, returning the playground JSON, or what is
/// wrong with the request.
pub fn run(request: &str, now_ms: impl Fn() -> f64) -> Result<String, String> {
	let request = catalog::Request::parse(request)?;
	let driver = driver::Driver::new(&now_ms);
	Ok((request.model.run)(request.fixed, &driver))
}

#[cfg(test)]
mod test;
