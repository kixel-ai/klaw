//! A [`Session`] closed by an abstract environment, so [`klaw::checker`] explores it
//! as TLC explores `SendCredit.tla`: the same steps, rules, witnesses, and configs.
//!
//! The environment is each subscription's cache, which holds every group from the start
//! and hands them out in any order; each task, awake or parked; and the peer, which
//! eventually frees every stream sent whole or reset. A live group's producer never
//! finishes, so its stream holds its credit until an open resets it.
//!
//! A world is the TLA+ state, split between the machine and its environment, so a check
//! visits exactly the states TLC does.

use std::fmt;

use klaw::{Disabled, Fair, Fairness, Machine, Property, Step};

use super::{Event, Mutant, Output, Session, Shape};

/// Where a group is, as far as the environment can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
	/// In the cache, not yet handed out.
	Cached,
	/// Handed out: waiting for credit or streaming, as the session says.
	Taken,
	/// Its stream was sent whole and has yet to be freed.
	Fin,
	/// Its stream was reset and has yet to be freed.
	Reset,
	/// Its stream was freed.
	Closed,
	/// Given up without a stream.
	Given,
}

/// A session and its environment.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct World<const S: usize, const G: usize> {
	/// The machine.
	pub session: Session<S, G>,
	/// Each subscription's groups.
	pub groups: [[Group; G]; S],
	/// Whether each subscription's task has a wake pending.
	pub awake: [bool; S],
	/// Each subscription's group whose producer never finishes, if any.
	pub live: [Option<u8>; S],
}

/// A step of the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
	/// An awake task's pass, its cursor handing out `pick` if admitted.
	Poll {
		/// The subscription.
		sub: usize,
		/// The cached group the cursor would hand out, if any is cached.
		pick: Option<u8>,
	},
	/// A stream is sent whole.
	Finish {
		/// The subscription.
		sub: usize,
		/// The group.
		group: u8,
	},
	/// The peer frees a stream sent whole or reset.
	Free {
		/// The subscription.
		sub: usize,
		/// The group.
		group: u8,
	},
}

/// What a group is in `SendCredit.tla`'s terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum St {
	/// `"cached"`
	Cached,
	/// `"opening"`
	Opening,
	/// `"serving"`
	Serving,
	/// `"fin"`
	Fin,
	/// `"reset"`
	Reset,
	/// `"closed"`
	Closed,
	/// `"given"`
	Given,
}

impl<const S: usize, const G: usize> World<S, G> {
	/// Every group cached and every task awake.
	pub fn new(shape: Shape<S>, live: [Option<u8>; S]) -> Self {
		Self {
			session: Session::new(shape),
			groups: [[Group::Cached; G]; S],
			awake: [true; S],
			live,
		}
	}

	/// Group `k` of subscription `s`, as the TLA+ model names its state.
	pub fn st(&self, s: usize, k: u8) -> St {
		match self.groups[s][(k - 1) as usize] {
			Group::Cached => St::Cached,
			Group::Taken if self.session.subs[s].opening == Some(k) => St::Opening,
			Group::Taken => St::Serving,
			Group::Fin => St::Fin,
			Group::Reset => St::Reset,
			Group::Closed => St::Closed,
			Group::Given => St::Given,
		}
	}

	fn apply(&mut self, out: &[Output]) {
		for output in out {
			match *output {
				Output::Wake(s) => self.awake[s] = true,
				Output::Park(s) => self.awake[s] = false,
				Output::Take { sub, group } => self.groups[sub][(group - 1) as usize] = Group::Taken,
				Output::Shed { sub, group } => self.groups[sub][(group - 1) as usize] = Group::Given,
				Output::Open { .. } => {}
				Output::Reset { sub, group } => self.groups[sub][(group - 1) as usize] = Group::Reset,
			}
		}
	}

	/// The event `action` tells the session: a poll carries what the cache holds.
	pub fn event(&self, action: Action) -> Event {
		match action {
			Action::Poll { sub, pick } => {
				let mut cached = 0u16;
				for (j, group) in self.groups[sub].iter().enumerate() {
					if *group == Group::Cached {
						cached |= 1 << j;
					}
				}
				Event::Poll { sub, cached, pick }
			}
			Action::Finish { sub, group } => Event::Finished { sub, group },
			Action::Free { .. } => Event::Freed,
		}
	}

	/// `s`'s group `k` waits for credit that only streams it may not reset hold.
	fn blocked(&self, s: usize, k: u8) -> bool {
		!self.session.credit() && self.session.candidate(s, k).is_none()
	}

	/// The measure every step but the last raises (`Progress`): first the groups' states,
	/// twice, and the places taken; then the opens asking and the tasks parked.
	fn measure(&self) -> (u32, u32) {
		let mut counted = 0;
		let mut waits = 0;
		for s in 0..S {
			for k in 1..=G as u8 {
				counted += 2 * match self.st(s, k) {
					St::Cached => 0,
					St::Opening => 1,
					St::Serving => 2,
					St::Fin | St::Reset => 3,
					St::Closed | St::Given => 4,
				};
			}
			let sub = &self.session.subs[s];
			counted += u32::from(sub.place.is_some());
			waits += u32::from(sub.asked) + u32::from(!self.awake[s]);
		}
		(counted, waits)
	}

	/// `Ends`: once quiet, every group was sent and freed or given up, is a live group's
	/// stream, or waits, blocked, or stays cached behind its subscription's blocked open.
	pub fn ends(&self) -> bool {
		(0..S).all(|s| {
			(1..=G as u8).all(|k| match self.st(s, k) {
				St::Closed | St::Given => true,
				St::Serving => self.live[s] == Some(k),
				St::Opening => self.blocked(s, k),
				St::Cached => self.session.subs[s].opening.is_some_and(|w| self.blocked(s, w)),
				St::Fin | St::Reset => false,
			})
		})
	}

	/// `TopDelivered`: once quiet, each subscription's highest-ranked group reached the
	/// peer, was reset, or is blocked.
	pub fn top_delivered(&self) -> bool {
		(0..S).all(|s| {
			let top = (1..=G as u8)
				.max_by_key(|&k| self.session.in_group(s, k))
				.expect("a group");
			match self.st(s, top) {
				St::Serving | St::Fin | St::Reset | St::Closed => true,
				St::Cached | St::Opening => self.blocked(s, top),
				St::Given => false,
			}
		})
	}
}

impl<const S: usize, const G: usize> World<S, G> {
	/// Take an action in the copy `next` gives, asked for only once the action is enabled. Every
	/// checker compared steps through here.
	pub fn take<'a>(&self, action: Action, next: impl FnOnce() -> &'a mut Self) -> Result<(), Disabled> {
		match action {
			Action::Poll { sub, .. } if !self.awake[sub] => return Err(Disabled),
			Action::Finish { sub, group } if self.live[sub] == Some(group) => return Err(Disabled),
			Action::Free { sub, group }
				if !matches!(self.groups[sub][(group - 1) as usize], Group::Fin | Group::Reset) =>
			{
				return Err(Disabled);
			}
			_ => {}
		}
		let mut out = Vec::new();
		let session = self.session.step(self.event(action), &mut out)?;
		let next = next();
		next.session = session;
		match action {
			Action::Poll { .. } => {}
			Action::Finish { sub, group } => next.groups[sub][(group - 1) as usize] = Group::Fin,
			Action::Free { sub, group } => next.groups[sub][(group - 1) as usize] = Group::Closed,
		}
		next.apply(&out);
		Ok(())
	}

	/// Whether no action is enabled: `Quiet`.
	pub fn settled(&self) -> bool {
		let mut actions = Vec::new();
		self.events(&mut actions);
		actions.into_iter().all(|action| {
			let mut next = *self;
			self.take(action, || &mut next).is_err()
		})
	}
}

/// `SendCreditQuiets.tla`'s liveness property, `<>Quiet`.
pub fn quiets<const S: usize, const G: usize>() -> Property<'static, World<S, G>> {
	Property::eventually("Quiet", World::settled)
}

impl<const S: usize, const G: usize> Fair for World<S, G> {
	type Class = ();

	fn fairness(&self, _: &Action, _: &Self, out: &mut Vec<Fairness>) {
		// `SendCredit.tla`'s `Spec` promises `WF_vars(System)`, one class for the whole disjunction.
		out.push(Fairness::Weak(()));
	}
}

impl<const S: usize, const G: usize> Machine for World<S, G> {
	type Event = Action;

	fn events(&self, out: &mut Vec<Action>) {
		for sub in 0..S {
			if self.awake[sub] {
				let mut any = false;
				for k in 1..=G as u8 {
					if self.groups[sub][(k - 1) as usize] == Group::Cached {
						out.push(Action::Poll { sub, pick: Some(k) });
						any = true;
					}
				}
				if !any {
					out.push(Action::Poll { sub, pick: None });
				}
			}
			for group in 1..=G as u8 {
				match self.groups[sub][(group - 1) as usize] {
					Group::Taken => out.push(Action::Finish { sub, group }),
					Group::Fin | Group::Reset => out.push(Action::Free { sub, group }),
					_ => {}
				}
			}
		}
	}

	fn step(&self, action: &Action, cx: Step<'_, Self>) -> klaw::Transition {
		let mut next = None;
		if self.take(*action, || next.insert(*self)).is_err() {
			return cx.refuse();
		}
		cx.replace(next.take().expect("an accepted action has a next state"))
			.done()
	}

	fn invariant(&self) -> Result<(), &'static str> {
		self.session.invariant()
	}

	fn transition(&self, _: &Action, next: &Self) -> Result<(), &'static str> {
		let (counted, waits) = self.measure();
		let (counted_next, waits_next) = next.measure();
		if counted_next > counted || (counted_next == counted && waits_next > waits) {
			Ok(())
		} else {
			Err("Progress")
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if !self.ends() {
			return Err("Ends");
		}
		if !self.top_delivered() {
			return Err("TopDelivered");
		}
		Ok(())
	}
}

impl<const S: usize, const G: usize> fmt::Debug for World<S, G> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let session = &self.session;
		write!(
			f,
			"opened={} freed={} resets={} arrivals={}",
			session.opened, session.freed, session.resets, session.arrivals
		)?;
		for s in 0..S {
			let sub = &session.subs[s];
			write!(f, " | s{}:", s + 1)?;
			for k in 1..=G as u8 {
				write!(f, " {k}={:?}", self.st(s, k))?;
			}
			if !self.awake[s] {
				write!(f, " parked")?;
			}
			if sub.asked {
				write!(f, " asked")?;
			}
			if let Some(place) = sub.place {
				write!(f, " place={}", place.arrival)?;
			}
			write!(f, " turn={}", sub.turn)?;
		}
		Ok(())
	}
}

/// `SendCredit.tla`'s configs: two subscriptions of three groups.
pub mod configs {
	use super::*;

	/// The world each config checks.
	pub type Credit = World<2, 3>;

	fn shape(high: [bool; 2], ascending: [bool; 2], max_streams: u8, mutant: Option<Mutant>) -> Shape<2> {
		Shape {
			priority: [u8::from(high[0]), u8::from(high[1])],
			ascending,
			max_streams,
			mutant,
		}
	}

	/// `SendCredit.cfg`: one newest first and one oldest first, over one stream of credit.
	pub fn base(mutant: Option<Mutant>) -> Credit {
		World::new(shape([false, false], [false, true], 1, mutant), [None, None])
	}

	/// `SendCreditLive.cfg`: as `base`, each subscription's group 2 never finishing.
	pub fn live(mutant: Option<Mutant>) -> Credit {
		World::new(shape([false, false], [false, true], 1, mutant), [Some(2), Some(2)])
	}

	/// `SendCreditPriority.cfg`: as `base`, the newest-first subscription at a higher priority.
	pub fn priority(mutant: Option<Mutant>) -> Credit {
		World::new(shape([true, false], [false, true], 1, mutant), [None, None])
	}

	/// `SendCreditStreams.cfg`: as `base` over two streams of credit, the orders swapped.
	pub fn streams(mutant: Option<Mutant>) -> Credit {
		World::new(shape([false, false], [true, false], 2, mutant), [None, None])
	}

	/// As [`streams`], with four groups a subscription, which `SendCredit.tla` has no config for.
	pub fn four_groups() -> World<2, 4> {
		World::new(streams(None).session.shape, [None, None])
	}

	/// As [`streams`], with five groups a subscription and group 5 live on each, reaching
	/// `130,416,327` distinct states for opt-in 100M+ scale benchmarking.
	pub fn five_groups_live() -> World<2, 5> {
		World::new(streams(None).session.shape, [Some(5), Some(5)])
	}
}

#[cfg(test)]
mod test;
