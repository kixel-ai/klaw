//! A machine symmetric in three of its parts, for searches by a canonical key.
#![allow(dead_code, reason = "each suite that shares this uses its own part of it")]

use klaw::{Machine, Step, WalkError, walk};

/// How many subscriptions each subscriber makes. Under Miri, just enough to break every rule.
const TRIES: u8 = if cfg!(miri) { 1 } else { 2 };

/// Three interchangeable subscribers to a relay that deduplicates them into one upstream
/// subscription: each subscribes and unsubscribes by a message the relay takes in any order,
/// and the relay subscribes upstream while any subscriber is joined. `bug` picks a rule to
/// break, every one symmetric in the subscribers.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Relay {
	pub subs: [Sub; 3],
	/// Which subscribers the relay counts.
	pub joined: [bool; 3],
	pub upstream: Upstream,
	/// Messages from subscribers in flight, at most one each, sorted.
	pub inbox: Vec<(u8, Msg)>,
	pub bug: Bug,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sub {
	pub want: bool,
	/// Whether the relay told it the subscription is live.
	pub live: bool,
	/// Subscriptions made, up to [`TRIES`].
	pub tries: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Upstream {
	Idle,
	Requested,
	Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Msg {
	Subscribe,
	Unsubscribe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Bug {
	None,
	/// No more than two subscribers joined at once.
	Invariant,
	/// No upstream request once the subscribers made three subscriptions.
	Transition,
	/// Every quiet state is a deadlock.
	Quiet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayEvent {
	Want(u8),
	Drop(u8),
	/// The inbox's message at this position.
	Deliver(usize),
	Ack,
}

/// What the relay asks upstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
	Subscribe,
	Cancel,
}

impl Relay {
	pub fn new(bug: Bug) -> Self {
		Self {
			subs: [Sub::default(); 3],
			joined: [false; 3],
			upstream: Upstream::Idle,
			inbox: Vec::new(),
			bug,
		}
	}

	pub fn in_flight(&self, id: u8) -> bool {
		self.inbox.iter().any(|&(from, _)| from == id)
	}

	pub fn send(&mut self, id: u8, msg: Msg) {
		self.inbox.push((id, msg));
		self.inbox.sort_unstable();
	}

	/// This state with subscriber `i` renamed `to[i]`.
	pub fn renamed(&self, to: [u8; 3]) -> Self {
		let mut renamed = self.clone();
		for (i, to) in to.map(usize::from).into_iter().enumerate() {
			renamed.subs[to] = self.subs[i];
			renamed.joined[to] = self.joined[i];
		}
		for (id, _) in &mut renamed.inbox {
			*id = to[usize::from(*id)];
		}
		renamed.inbox.sort_unstable();
		renamed
	}

	/// The least renaming, the same for every state the renamings take into each other.
	pub fn canonical(&self) -> Self {
		const RENAMINGS: [[u8; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
		RENAMINGS.iter().map(|&to| self.renamed(to)).min().expect("renamings")
	}

	/// The events enabled here.
	pub fn enabled(&self) -> usize {
		let mut events = Vec::new();
		self.events(&mut events);
		events.into_iter().filter(|event| self.next(event).is_some()).count()
	}

	/// The state `event` steps to, outside any search.
	pub fn next(&self, event: &RelayEvent) -> Option<Self> {
		let mut walk = walk(self.clone());
		match walk.step(*event) {
			Ok(next) => Some(next.clone()),
			Err(WalkError::Disabled(_)) => None,
			Err(error) => panic!("{error}"),
		}
	}
}

impl Machine for Relay {
	type Event = RelayEvent;

	fn step(&self, event: &RelayEvent, cx: Step<'_, Self>) -> klaw::Transition {
		match event {
			RelayEvent::Want(id) => {
				let id = *id;
				let sub = self.subs[usize::from(id)];
				if sub.want || sub.tries == TRIES || self.in_flight(id) {
					return cx.refuse();
				}
				let (next, commit) = cx.mutate();
				next.subs[usize::from(id)] = Sub {
					want: true,
					tries: sub.tries + 1,
					..sub
				};
				next.send(id, Msg::Subscribe);
				commit.done()
			}
			RelayEvent::Drop(id) => {
				let id = *id;
				if !self.subs[usize::from(id)].want || self.in_flight(id) {
					return cx.refuse();
				}
				let (next, commit) = cx.mutate();
				let sub = &mut next.subs[usize::from(id)];
				sub.want = false;
				sub.live = false;
				next.send(id, Msg::Unsubscribe);
				commit.done()
			}
			RelayEvent::Deliver(at) => {
				let at = *at;
				if at >= self.inbox.len() {
					return cx.refuse();
				}
				let (next, mut commit) = cx.mutate();
				let (id, msg) = next.inbox.remove(at);
				let id = usize::from(id);
				next.joined[id] = msg == Msg::Subscribe;
				match (msg, self.upstream) {
					(Msg::Subscribe, Upstream::Idle) => {
						next.upstream = Upstream::Requested;
						commit.emit(|| Request::Subscribe);
					}
					(Msg::Subscribe, Upstream::Active) => next.subs[id].live = true,
					(Msg::Unsubscribe, Upstream::Requested | Upstream::Active) if next.joined == [false; 3] => {
						next.upstream = Upstream::Idle;
						commit.emit(|| Request::Cancel);
					}
					_ => {}
				}
				commit.done()
			}
			RelayEvent::Ack => {
				if self.upstream != Upstream::Requested {
					return cx.refuse();
				}
				let (next, commit) = cx.mutate();
				next.upstream = Upstream::Active;
				for (sub, joined) in next.subs.iter_mut().zip(self.joined) {
					sub.live |= joined && sub.want;
				}
				commit.done()
			}
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if (self.upstream != Upstream::Idle) != self.joined.contains(&true) {
			return Err("Dedup");
		}
		let live = self.subs.iter().zip(self.joined);
		if live.clone().any(|(sub, joined)| sub.live && !joined)
			|| self.upstream != Upstream::Active && live.clone().any(|(sub, _)| sub.live)
		{
			return Err("Live");
		}
		if self.bug == Bug::Invariant && self.joined == [true; 3] {
			return Err("AtMostTwo");
		}
		Ok(())
	}

	fn events(&self, out: &mut Vec<RelayEvent>) {
		for id in 0..3 {
			out.extend([RelayEvent::Want(id), RelayEvent::Drop(id)]);
		}
		out.extend((0..self.inbox.len()).map(RelayEvent::Deliver));
		out.push(RelayEvent::Ack);
	}

	fn transition(&self, _: &RelayEvent, next: &Self) -> Result<(), &'static str> {
		let tries: u8 = next.subs.iter().map(|sub| sub.tries).sum();
		let requested = self.upstream == Upstream::Idle && next.upstream == Upstream::Requested;
		if self.bug == Bug::Transition && tries >= 3 && requested {
			return Err("NoChurn");
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.bug == Bug::Quiet {
			Err("Deadlock")
		} else {
			Ok(())
		}
	}
}

/// Whether a step into an already visited state drops the last subscriber.
pub fn cancels(before: &Relay, event: &RelayEvent, after: &Relay) -> bool {
	matches!(event, RelayEvent::Deliver(_)) && before.upstream != Upstream::Idle && after.upstream == Upstream::Idle
}
