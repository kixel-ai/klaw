//! Linearizable reads from a Raft leader that a partition may have deposed.

use klaw::{Disabled, Machine, Step};
use klaw_trace::Flow;

use crate::catalog::{Choice, Knob, Model, Request};
use crate::driver::{Driver, MAX_STATES, stats};

pub(crate) const MODEL: Model = Model {
	id: "raft",
	title: "Raft leader lease",
	about: "Three nodes elect leaders and commit writes while the network cuts nodes off. A read must see every committed write, though a leader cut off by a partition cannot know it was replaced.",
	bug: "A leader trusts its lease, which a slow clock keeps alive after another is elected.",
	fix: "A leader first confirms with a quorum that it still leads (ReadIndex).",
	unit: "states",
	knobs: &[
		Knob {
			id: "matching",
			label: "Matching",
			options: &[
				Choice::new("exact", "Exact"),
				Choice::new("quotient", "Quotient, ignoring the read count"),
			],
			when: &[],
		},
		Knob {
			id: "terms",
			label: "Terms",
			options: &[Choice::new("2", "2"), Choice::new("3", "3")],
			when: &[],
		},
	],
	run,
};

const NODES: usize = 3;
const WRITES: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Node {
	term: u8,
	leads: bool,
	/// Writes in its log.
	log: u8,
}

/// The read counter wraps here.
const READS: u8 = 8;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Cluster {
	fixed: bool,
	max_term: u8,
	nodes: [Node; NODES],
	/// The node the network cuts off from the others.
	cut: Option<usize>,
	/// Writes committed by any leader.
	committed: u8,
	/// Reads answered, modulo [`READS`]. Nothing looks at it.
	reads: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Cut(usize),
	Heal,
	Elect(usize),
	/// A leader sends its term and log to the nodes it reaches.
	Heartbeat(usize),
	Write(usize),
	Read(usize),
}

use Event::{Cut, Elect, Heal, Heartbeat, Read, Write};

// site:start
impl Cluster {
	fn reaches(&self, a: usize, b: usize) -> bool {
		a == b || (self.cut != Some(a) && self.cut != Some(b))
	}

	/// Whether most nodes answer `n` and accept its term.
	fn quorum(&self, n: usize) -> bool {
		let accepts = |&p: &usize| self.reaches(n, p) && self.nodes[p].term <= self.nodes[n].term;
		(0..NODES).filter(accepts).count() > NODES / 2
	}

	/// What the reads and writes to come depend on, which leaves out the count of reads.
	fn key(&self) -> ([Node; NODES], Option<usize>, u8) {
		(self.nodes, self.cut, self.committed)
	}

	/// The nodes that `n` reaches follow it, taking its term and log.
	fn follow(&mut self, n: usize) {
		for p in (0..NODES).filter(|&p| p != n) {
			if self.reaches(n, p) && self.nodes[p].term <= self.nodes[n].term {
				self.nodes[p] = Node {
					leads: false,
					..self.nodes[n]
				};
			}
		}
	}
}

impl Machine for Cluster {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.push(Heal);
		for n in 0..NODES {
			out.extend([Cut(n), Elect(n), Heartbeat(n), Write(n), Read(n)]);
		}
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		match event {
			Cut(n) if self.cut.is_none() => cx.mutate().cut = Some(n),
			Heal if self.cut.is_some() => cx.mutate().cut = None,
			Elect(n) if !self.nodes[n].leads => {
				let voters = || (0..NODES).filter(|&p| self.reaches(n, p)).map(|p| self.nodes[p]);
				let votes = voters().filter(|voter| voter.log <= self.nodes[n].log);
				let term = voters().map(|voter| voter.term).max().unwrap_or(0) + 1;
				if votes.count() <= NODES / 2 || term > self.max_term {
					return Err(Disabled);
				}
				let next = cx.mutate();
				next.nodes[n].term = term;
				next.nodes[n].leads = true;
				for p in (0..NODES).filter(|&p| p != n && self.reaches(n, p)) {
					next.nodes[p] = Node {
						term,
						leads: false,
						..self.nodes[p]
					};
				}
			}
			Heartbeat(n) if self.nodes[n].leads => cx.mutate().follow(n),
			Write(n) if self.nodes[n].leads && self.quorum(n) && self.committed < WRITES => {
				let next = cx.mutate();
				next.nodes[n].log += 1;
				next.committed = next.nodes[n].log;
				next.follow(n);
			}
			// site:fix
			Read(n) if self.fixed && !self.quorum(n) => return Err(Disabled),
			Read(n) if self.nodes[n].leads => {
				let log = self.nodes[n].log;
				cx.require(log == self.committed, "StaleRead");
				cx.emit(|| format!("{log} writes"));
				cx.mutate().reads = (self.reads + 1) % READS;
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}
}
// site:end

fn flow(before: &Cluster, event: &Event, after: &Cluster) -> Vec<Flow> {
	let node = |n: usize| format!("node {n}");
	let to_peers = |n: usize, label: String| {
		let peers = (0..NODES).filter(move |&p| p != n);
		peers.map(move |p| {
			let flow = Flow::new(node(n), node(p), label.clone());
			if before.reaches(n, p) { flow } else { flow.dropped() }
		})
	};
	match *event {
		Cut(_) | Heal => Vec::new(),
		Elect(n) => to_peers(n, format!("vote, term {}", after.nodes[n].term)).collect(),
		Heartbeat(n) => to_peers(n, format!("term {}", before.nodes[n].term)).collect(),
		Write(n) => {
			let mut flows = vec![Flow::new("client", node(n), format!("write {}", after.committed))];
			flows.extend(to_peers(n, format!("append {}", after.committed)));
			flows
		}
		Read(n) => {
			let mut flows = vec![Flow::new("client", node(n), "read")];
			if before.fixed {
				flows.extend(to_peers(n, "still leading?".into()));
			}
			flows.push(Flow::new(node(n), "client", format!("{} writes", before.nodes[n].log)));
			flows
		}
	}
}

fn run(request: &Request, driver: &Driver<'_>) -> String {
	let mut nodes = [Node {
		term: 1,
		leads: false,
		log: 0,
	}; NODES];
	nodes[0].leads = true;
	let init = Cluster {
		fixed: request.fixed,
		max_term: request.number("terms"),
		nodes,
		cut: None,
		committed: 0,
		reads: 0,
	};
	let mut search = klaw::checker(init).max_states(MAX_STATES).on_progress(driver.watch());
	if request.fixed {
		search = search
			.cover("an old leader misses a write", |cluster| {
				cluster
					.nodes
					.iter()
					.any(|node| node.leads && node.log < cluster.committed)
			})
			.cover_step(
				"a new leader serves a read",
				|cluster, event, _| matches!(*event, Read(n) if cluster.nodes[n].term > 1 && cluster.committed > 0),
			);
	}
	if cfg!(test) {
		search = search.audit();
	}
	let matching = request.get("matching");
	// All that `key` leaves out is the count of reads, so keeping that too matches exactly. One type of
	// search does both, as each more adds about 30 KB to what the page downloads.
	let exact = matching == "exact";
	let result = search
		.quotient(|cluster: &Cluster| (cluster.key(), exact.then_some(cluster.reads)))
		.check();
	driver
		.finish(
			stats(&result, |report| report.stats),
			&result,
			"Raft leader lease",
			matching,
		)
		.actors(["client", "node 0", "node 1", "node 2"])
		.with_flow(flow)
		.to_json()
}
