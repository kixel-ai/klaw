//! Only the JSON that site.js renders. Compare typed fields before formatting their labels.

use std::fmt::{Debug, Display, Write as _};

use klaw::{Bound, Error, Machine, Report, Stats, TaskState, Tasks, Trace, Witness};

fn quote(text: &str) -> String {
	let mut out = String::from("\"");
	for ch in text.chars() {
		match ch {
			'"' => out.push_str("\\\""),
			'\\' => out.push_str("\\\\"),
			'\0'..='\x1f' => write!(out, "\\u{:04x}", ch as u32).unwrap(),
			_ => out.push(ch),
		}
	}
	out.push('"');
	out
}

fn strings(items: &[impl AsRef<str>]) -> String {
	items
		.iter()
		.map(|item| quote(item.as_ref()))
		.collect::<Vec<_>>()
		.join(",")
}

/// A machine and a history check share the verdict and differ in how to replay a path.
pub(crate) fn json<P>(
	elapsed_ms: u64,
	result: Result<(Stats, &[Witness<P>]), &Error<P>>,
	steps: impl Fn(&P) -> Vec<String>,
) -> String {
	let (stats, verdict) = match result {
		Ok((stats, witnesses)) => {
			let mut paths = Vec::new();
			for witness in witnesses {
				let name = quote(&witness.name);
				let path = steps(&witness.path).join(",");
				paths.push(format!(r#"{{"name":{name},"steps":[{path}]}}"#));
			}
			(
				stats,
				format!(r#""outcome":"passed","witnesses":[{}]"#, paths.join(",")),
			)
		}
		Err(Error::Violation(v)) => {
			assert!(!v.is_lasso(), "the playground checks only safety rules");
			let rule = quote(&v.rule);
			let path = steps(v.trace());
			let stem = path.len() - 1; // Step zero is the initial state.
			let verdict = format!(
				r#""outcome":"violation","rule":{rule},"path":{{"stem":{stem}}},"steps":[{}]"#,
				path.join(",")
			);
			(v.stats.expect("a search counts states or histories"), verdict)
		}
		Err(Error::Exceeded(e)) => {
			let kind = match e.bound {
				Bound::Stopped => "stopped",
				Bound::States(_) => "states",
				Bound::Histories(_) => "histories",
				Bound::Depth(_) => "depth",
				_ => panic!("unknown playground bound"),
			};
			(e.stats, format!(r#""outcome":"exceeded","bound":{{"kind":"{kind}"}}"#))
		}
		Err(Error::Uncovered(u)) => (
			u.stats,
			format!(r#""outcome":"uncovered","missing":[{}]"#, strings(&u.missing)),
		),
		Err(_) => panic!("unknown playground outcome"),
	};
	format!(
		r#"{{"elapsed_ms":{elapsed_ms},"stats":{{"distinct":{}}},{verdict}}}"#,
		stats.distinct
	)
}

pub(crate) fn machine<M: Machine>(
	elapsed_ms: u64,
	result: &Result<Report<'_, M>, Error<Trace<M>>>,
	compare: fn(&M, &M, &mut Diff),
) -> String {
	let result = result.as_ref().map(|report| (report.stats, report.witnesses()));
	json(elapsed_ms, result, |trace| {
		let mut replay = trace.replay();
		let mut steps = vec![step(0, None, &[], Diff::default(), None)];
		let mut before = trace.init.clone();
		while let Some(event) = replay.step() {
			let mut diff = Diff::default();
			compare(&before, replay.state(), &mut diff);
			steps.push(step(replay.taken(), Some(event), replay.outputs(), diff, None));
			before.clone_from(replay.state());
		}
		steps
	})
}

pub(crate) fn step(
	index: usize,
	event: Option<&dyn Debug>,
	outputs: &[String],
	diff: Diff,
	tasks: Option<&Tasks<'_>>,
) -> String {
	let event = event.map_or_else(|| "null".to_owned(), |e| quote(&format!("{e:?}")));
	let mut out = format!(
		r#"{{"index":{index},"event":{event},"outputs":[{}],"diff":[{}]"#,
		strings(outputs),
		diff.0.join(",")
	);
	if let Some(tasks) = tasks {
		let mut rows = Vec::new();
		for task in tasks.ids() {
			let id = task.index();
			let state = match tasks.state(task).expect("spawned task") {
				TaskState::Ready => "ready",
				TaskState::Parked => "parked",
				TaskState::Done => "done",
				TaskState::Cancelled => "cancelled",
			};
			let orphaned = tasks.is_orphaned(task);
			rows.push(format!(r#"{{"id":{id},"state":"{state}","orphaned":{orphaned}}}"#));
		}
		write!(out, r#","tasks":[{}]"#, rows.join(",")).unwrap();
	}
	out.push('}');
	out
}

#[derive(Default)]
pub(crate) struct Diff(Vec<String>);

impl Diff {
	pub(crate) fn field<T: Debug + PartialEq>(&mut self, path: impl Display, before: T, after: T) {
		self.item(path, Some(before), Some(after));
	}

	/// A missing list item displays as ∅, distinct from a field with value None.
	pub(crate) fn item<T: Debug + PartialEq>(&mut self, path: impl Display, before: Option<T>, after: Option<T>) {
		if before != after {
			let text = |v: Option<T>| v.map_or_else(|| "null".to_owned(), |v| quote(&format!("{v:?}")));
			let path = quote(&path.to_string());
			let (before, after) = (text(before), text(after));
			self.0
				.push(format!(r#"{{"path":{path},"before":{before},"after":{after}}}"#));
		}
	}
}
