//! Which reductions still require an audit decision.

#[cfg(doc)]
use crate::Checker;

/// The default [`Checker`] policy. Nothing merges states, so no audit is required.
#[derive(Clone, Copy, Debug)]
pub struct Unreduced;

/// A [`Checker`] that needs an [audit](Checker::audit) or an explicit
/// [assumption](Checker::assume_sound) before it can search.
#[derive(Clone, Copy, Debug)]
pub struct Unaudited;

/// A [`Checker`] with a full, limited, or merge audit configured.
#[derive(Clone, Copy, Debug)]
pub struct Audited;

/// A [`Checker`] whose current reduction is [assumed sound](Checker::assume_sound).
#[derive(Clone, Copy, Debug)]
pub struct Assumed;

mod sealed {
	pub trait Policy: 'static {}
	impl Policy for super::Unreduced {}
	impl Policy for super::Unaudited {}
	impl Policy for super::Audited {}
	impl Policy for super::Assumed {}
}

/// A [`Checker`] policy that permits running a search. Sealed.
///
/// For example, a symmetry reduction needs a policy even for a safety check.
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).canonical(Clone::clone).check();
/// }
/// # fn main() {}
/// ```
///
/// An audit can go on either side of the reduction.
///
/// ```
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init.clone()).canonical(Clone::clone).audit().check();
///     let _ = klaw::checker(init).audit().canonical(Clone::clone).check();
/// }
/// # fn main() {}
/// ```
pub trait AuditReady: sealed::Policy {}
impl AuditReady for Unreduced {}
impl AuditReady for Audited {}
impl AuditReady for Assumed {}

/// A [`Checker`] policy that still allows selecting an audit. Sealed.
pub trait CanAudit: sealed::Policy {}
impl CanAudit for Unreduced {}
impl CanAudit for Unaudited {}

/// How a reduction changes a [`Checker`]'s audit policy. Sealed.
pub trait WeakenAudit: sealed::Policy {
	/// An existing audit covers the reduction. Otherwise a decision is required.
	type Next: sealed::Policy;
}

impl WeakenAudit for Unreduced {
	type Next = Unaudited;
}
impl WeakenAudit for Audited {
	type Next = Audited;
}

// Each rejection has its own block so one missing method can't mask another.
#[cfg(doctest)]
/// ```
/// pub fn search<M: klaw::Machine>(init: M, graph: &[klaw::Property<'_, M, klaw::Graph>]) {
///     let run = || klaw::checker(init.clone());
///     let _ = run().canonical(Clone::clone).audit().with_properties(graph.iter()).properties();
///     let _ = run().quotient(Clone::clone).audit().with_properties(graph.iter()).properties();
///     let _ = run().canonical(Clone::clone).audit().check();
///     let _ = run().canonical(Clone::clone).audit().find(|_| true);
///     let _ = run().canonical(Clone::clone).audit().find_quiet(|_| true);
///     let _ = run().canonical(Clone::clone).audit().find_step(|_, _, _| true);
/// }
/// pub fn fair<M: klaw::Fair>(init: M, live: &[klaw::Property<'_, M>]) {
///     let _ = klaw::checker(init).quotient(Clone::clone).audit().with_properties(live.iter()).live();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M, graph: &[klaw::Property<'_, M, klaw::Graph>]) {
///     let _ = klaw::checker(init).canonical(Clone::clone).with_properties(graph.iter()).properties();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M, graph: &[klaw::Property<'_, M, klaw::Graph>]) {
///     let _ = klaw::checker(init).quotient(Clone::clone).with_properties(graph.iter()).properties();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Fair>(init: M, live: &[klaw::Property<'_, M>]) {
///     let _ = klaw::checker(init).quotient(Clone::clone).with_properties(live.iter()).live();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).canonical(Clone::clone).find(|_| true);
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).canonical(Clone::clone).find_quiet(|_| true);
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).canonical(Clone::clone).find_step(|_, _, _| true);
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).audit().audit_limit(10);
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).canonical(Clone::clone).audit_merges().audit();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).canonical(Clone::clone).assume_sound().audit();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).assume_sound();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).audit().assume_sound();
/// }
/// # fn main() {}
/// ```
mod tests {}
