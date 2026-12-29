//! Which matching choices still require an audit decision.

#[cfg(doc)]
use crate::Checker;

/// The default [`Checker`] policy. Full states are matched by equality.
#[derive(Clone, Copy, Debug)]
pub struct Exact;

/// A [`Checker`] that needs an [audit](Checker::audit) or an explicit
/// [assumption](Checker::assume_sound) before it can search.
#[derive(Clone, Copy, Debug)]
pub struct Unaudited;

/// A [`Checker`] with a full, limited, or merge audit configured.
#[derive(Clone, Copy, Debug)]
pub struct Audited;

/// A [`Checker`] whose current matching choices are [assumed sound](Checker::assume_sound).
#[derive(Clone, Copy, Debug)]
pub struct Assumed;

mod sealed {
	pub trait Policy: 'static {}
	impl Policy for super::Exact {}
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
impl AuditReady for Exact {}
impl AuditReady for Audited {}
impl AuditReady for Assumed {}

/// A [`Checker`] policy that still allows selecting an audit. Sealed.
pub trait CanAudit: sealed::Policy {}
impl CanAudit for Exact {}
impl CanAudit for Unaudited {}

/// How a reduction or fingerprint changes a [`Checker`]'s audit policy. Sealed.
pub trait WeakenAudit: sealed::Policy {
	/// An existing audit covers the new choice. Otherwise a decision is required.
	type Next: WeakenAudit;
}

impl WeakenAudit for Exact {
	type Next = Unaudited;
}
impl WeakenAudit for Unaudited {
	type Next = Unaudited;
}
impl WeakenAudit for Assumed {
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
///     let _ = run().canonical(Clone::clone).audit().with_properties(graph[0].clone(), graph.iter().skip(1).cloned()).properties();
///     let _ = run().quotient(Clone::clone).audit().with_properties(graph[0].clone(), graph.iter().skip(1).cloned()).properties();
///     let _ = run().fingerprint().audit().check();
///     let _ = run().canonical(Clone::clone).assume_sound().fingerprint().audit().check();
///     let _ = run().fingerprint().audit().find(|_| true);
///     let _ = run().fingerprint().audit().find_quiet(|_| true);
///     let _ = run().fingerprint().audit().find_step(|_, _, _| true);
/// }
/// pub fn fair<M: klaw::Fair>(init: M, live: &[klaw::Property<'_, M>]) {
///     let _ = klaw::checker(init).quotient(Clone::clone).audit().with_properties(live[0].clone(), live.iter().skip(1).cloned()).live();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M, graph: &[klaw::Property<'_, M, klaw::Graph>]) {
///     let _ = klaw::checker(init).canonical(Clone::clone).with_properties(graph[0].clone(), graph.iter().skip(1).cloned()).properties();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M, graph: &[klaw::Property<'_, M, klaw::Graph>]) {
///     let _ = klaw::checker(init).quotient(Clone::clone).with_properties(graph[0].clone(), graph.iter().skip(1).cloned()).properties();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Fair>(init: M, live: &[klaw::Property<'_, M>]) {
///     let _ = klaw::checker(init).quotient(Clone::clone).with_properties(live[0].clone(), live.iter().skip(1).cloned()).live();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).fingerprint().check();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).canonical(Clone::clone).assume_sound().fingerprint().check();
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).fingerprint().find(|_| true);
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).fingerprint().find_quiet(|_| true);
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail,E0599
/// pub fn search<M: klaw::Machine>(init: M) {
///     let _ = klaw::checker(init).fingerprint().find_step(|_, _, _| true);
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
///     let _ = klaw::checker(init).fingerprint().assume_sound().audit();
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
