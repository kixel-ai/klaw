//! Every model as the page runs it: which rule breaks, how soon, and how many states there are.
//! In these tests each small model is also audited.

use klaw_trace::{Format, format_diff, validate};

use super::*;

/// Hears every tick, and stops the search at `stop_at` states.
#[derive(Default)]
struct Watch {
	now_ms: f64,
	stop_at: Option<usize>,
	phases: Vec<Phase>,
	distinct: usize,
	levels: Vec<usize>,
}

impl Host for Watch {
	fn now_ms(&mut self) -> f64 {
		self.now_ms += 40.0;
		self.now_ms
	}

	fn progress(&mut self, tick: &Tick<'_>) -> bool {
		self.phases.push(tick.phase);
		self.distinct = tick.stats.distinct;
		self.levels = tick.levels.to_vec();
		self.stop_at.is_some_and(|most| tick.stats.distinct >= most)
	}
}

/// What a request returns, checked to be a whole document.
fn trace(request: &str) -> (String, Watch) {
	let mut watch = Watch::default();
	let json = run(request, &mut watch).unwrap_or_else(|problem| panic!("{request}: {problem}"));
	validate(&json).unwrap_or_else(|invalid| panic!("{request}: {invalid}"));
	assert_eq!(watch.phases.last(), Some(&Phase::Done), "{request}");
	(json, watch)
}

/// The document's verdict, such as `model: Rule broken after 3 steps (10 distinct)`.
fn verdict(json: &str) -> String {
	let text = format_diff(json, Format::Compact).expect("a whole document");
	text.lines().next().expect("a verdict").to_owned()
}

/// Whether the search passes, visiting `distinct` states and giving each witness.
#[track_caller]
fn passes(request: &str, distinct: usize, witnesses: &[&str]) {
	let (json, watch) = trace(&format!("{request}&variant=fixed"));
	let verdict = verdict(&json);
	assert!(
		verdict.ends_with(&format!(": Every rule holds ({distinct} distinct)")),
		"{request}: {verdict}"
	);
	assert_eq!(watch.distinct, distinct);
	assert_eq!(watch.levels.iter().sum::<usize>(), distinct, "{request}");
	let given = json.matches(r#""name":"#).count();
	assert_eq!(given, witnesses.len(), "{request}");
	for name in witnesses {
		assert!(json.contains(&format!(r#""name":"{name}""#)), "{request}: {name}");
	}
}

#[track_caller]
fn breaks(request: &str, broken: &str) {
	let (json, _) = trace(request);
	let verdict = verdict(&json);
	assert!(verdict.contains(broken), "{request}: {verdict}");
}

const MOQ: &[&str] = &["every group arrives", "a late STOP_SENDING"];

#[test]
fn moq_mints_credit() {
	for matching in ["exact", "fingerprint"] {
		// A rule comes before any property.
		for check in ["safety", "liveness"] {
			breaks(
				&format!("model=moq&matching={matching}&check={check}"),
				": WithinCredit broken after 6 steps",
			);
		}
		passes(&format!("model=moq&matching={matching}"), 208, MOQ);
	}
}

#[test]
fn moq_delivers_only_under_strong_fairness() {
	breaks(
		"model=moq&variant=fixed&check=liveness&fairness=weak",
		": AllDelivered broken by a lasso of 0 steps and a cycle of 2 steps (208 distinct)",
	);
	passes("model=moq&check=liveness&fairness=strong", 208, MOQ);
}

#[test]
fn moq_scales_to_what_tlc_counts() {
	let witnesses = &[
		"an open waits in line",
		"a stream is reset to make room",
		"a group gives way",
	];
	for options in ["", "&matching=fingerprint"] {
		passes(&format!("model=moq&scale=live{options}"), 41_622, witnesses);
		passes(&format!("model=moq&scale=streams{options}"), 296_373, witnesses);
	}
	breaks("model=moq&scale=live", "SendCreditLive: Ends broken after 7 steps");
	breaks(
		"model=moq&scale=streams",
		"SendCreditStreams: Ends broken after 13 steps",
	);
}

#[test]
fn two_phase_commit_forgets_what_it_did_not_log() {
	for (participants, crashes, steps, distinct) in [(2, 1, 7, 44), (2, 2, 7, 70), (3, 1, 8, 114), (3, 2, 8, 184)] {
		let request = format!("model=two_phase&participants={participants}&crashes={crashes}");
		breaks(&request, &format!(": AtomicCommit broken after {steps} steps"));
		let witnesses = &[
			"every participant commits",
			"every participant aborts",
			"a commit survives a crash",
		];
		passes(&request, distinct, witnesses);
	}
}

#[test]
fn ring_overwrites_a_slot() {
	for (producers, capacity, distinct) in [(2, 2, 704), (2, 4, 1_996), (3, 2, 21_273), (3, 4, 111_459)] {
		let request = format!("model=ring&producers={producers}&capacity={capacity}");
		breaks(&request, ": SlotOverwritten broken after 6 steps");
		let witnesses = &[
			"a compare-and-swap fails",
			"the ring fills up",
			"a push wraps around",
			"every item is popped",
		];
		passes(&request, distinct, witnesses);
	}
	// Steps show what they push.
	assert!(trace("model=ring").0.contains(r#""outputs":["\"push Item(0, 0)\""]"#));
}

#[test]
fn raft_reads_behind_a_partition() {
	for (terms, exact, quotient) in [(2, 1_824, 228), (3, 5_376, 672)] {
		for (matching, distinct) in [("exact", exact), ("quotient", quotient)] {
			let request = format!("model=raft&terms={terms}&matching={matching}");
			breaks(&request, ": StaleRead broken after 4 steps");
			let witnesses = &["an old leader misses a write", "a new leader serves a read"];
			passes(&request, distinct, witnesses);
		}
	}
}

#[test]
fn semaphore_loses_a_wakeup() {
	let witnesses = &["every task finishes", "a cancelled waiter passes its wakeup on"];
	for (cancels, spurious, distinct) in [(1, 0, 985), (1, 1, 2_731), (2, 0, 1_951), (2, 1, 5_347)] {
		let request = format!("model=semaphore&waiters=2&cancels={cancels}&spurious={spurious}");
		breaks(&request, ": LostWakeup broken after 5 steps");
		passes(&request, distinct, witnesses);
	}
	passes("model=semaphore&waiters=3", 32_573, witnesses);
	breaks("model=semaphore&waiters=3", ": LostWakeup broken after 6 steps");
	breaks("model=semaphore&waiters=4", ": LostWakeup broken after 7 steps");
	breaks("model=semaphore&waiters=4&variant=fixed", "exceeded the bound of 50000");

	let (json, _) = trace("model=semaphore");
	assert!(json.contains(r#""state":"parked","orphaned":false"#), "{json}");
}

/// Every trace joins the actors it names, and every variant of every model runs.
#[test]
fn every_setting_runs() {
	for model in catalog::MODELS {
		let mut requests = vec![format!("model={}", model.id)];
		for knob in model.knobs {
			let choices = knob.options.iter();
			requests = choices
				.flat_map(|choice| {
					requests
						.iter()
						.map(move |r| format!("{r}&{}={}", knob.id, choice.value))
				})
				.collect();
		}
		for request in requests {
			// The scale presets have a test of their own.
			if request.contains("scale=live") || request.contains("scale=streams") {
				continue;
			}
			for variant in ["buggy", "fixed"] {
				let (json, _) = trace(&format!("{request}&variant={variant}"));
				assert!(json.contains(r#""flow":[{"from""#), "{request}");
			}
		}
	}
}

#[test]
fn the_host_stops_a_search() {
	let mut watch = Watch {
		stop_at: Some(1_000),
		..Watch::default()
	};
	let json = run("model=moq&scale=streams&variant=fixed", &mut watch).expect("a request");
	validate(&json).expect("a whole document");
	assert!(json.contains(r#""bound":{"kind":"stopped"}"#));
	assert!(json.contains(r#""elapsed_ms":40"#), "the time between the two readings");
	assert!((1_000..10_000).contains(&watch.distinct), "{}", watch.distinct);
}

#[test]
fn bad_requests_are_refused() {
	for (request, problem) in [
		("", r#""" has no `=`"#),
		("variant=buggy", "no model is given"),
		("model=paxos", r#"there is no model "paxos""#),
		("model=moq&variant=worse", r#"there is no variant "worse""#),
		("model=moq&scale=huge", r#""huge" is no value of "scale""#),
		("model=ring&scale=small", r#""ring" has no setting "scale""#),
		("model=moq&model=ring", r#""model" is given twice"#),
	] {
		assert_eq!(run(request, &mut Watch::default()), Err(problem.to_owned()));
	}
}

/// The catalog is written with no escapes, and each `when` names a setting that exists.
#[test]
fn the_catalog_is_plain() {
	let plain = |text: &str| {
		assert!(
			!text.contains(['"', '\\']) && !text.contains(char::is_control),
			"{text}"
		)
	};
	for model in catalog::MODELS {
		for text in [model.id, model.title, model.about, model.bug, model.fix, model.unit] {
			plain(text);
		}
		for knob in model.knobs {
			plain(knob.id);
			plain(knob.label);
			for choice in knob.options {
				plain(choice.value);
				plain(choice.label);
				if let Some(shown) = &choice.shows {
					plain(shown.code);
					plain(shown.bug);
					plain(shown.fix);
				}
			}
			for (other, value) in knob.when {
				let other = model.knobs.iter().find(|knob| knob.id == *other).expect("a setting");
				assert!(other.options.iter().any(|choice| choice.value == *value));
			}
		}
	}
	let json = catalog::json();
	assert!(json.starts_with(r#"[{"id":"moq","title":"MoQ stream credit","#));
	assert!(json.contains(r#""when":{"scale":"small","check":"liveness"}"#));
	assert!(json.contains(r#""budget_ms":60000,"shows":{"code":"leave","bug":"In moq"#));
}
