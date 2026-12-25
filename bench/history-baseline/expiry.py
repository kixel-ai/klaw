#!/usr/bin/env python3
"""Time MoQ's seconds-long history checks by thread count, alone and inside their whole test binary."""

import argparse
import csv
import json
import os
import re
import resource
import shutil
import subprocess
import sys
import tarfile
import time
from urllib.request import urlopen

from run import ROOT, replace_once, source_file

MOQ = "8844d4db4a"
SWEEPS = ("cold_copies_read_as_the_source_after_expiry", "warm_copies_read_as_the_source_after_expiry")
# MoQ's one klaw model in this binary, moved from the klaw release it pins to this checkout's API.
PORT = (
	("	use klaw::{Disabled, History};\n", "	use klaw::{Disabled, History, ReplayCx};\n"),
	(
		"		fn replay(&self, events: &[Event]) -> Result<Self::Observation, Disabled> {\n",
		"		fn replay(&self, events: &[Event], _: &mut ReplayCx) -> Result<Self::Observation, Disabled> {\n",
	),
	("			Err(klaw::history::Error::Broken(violation)) => {\n", "			Err(klaw::Error::Violation(violation)) => {\n"),
	("model.differing(&violation.events)", "model.differing(violation.trace())"),
)
# Choose the threads at run time, 0 for one thread's own `check`, and print each check's time and
# result. With `KLAW_LATE`, time a check that fails at the last history a passing one accepts.
CHECK = "		match klaw::history(model, depth).check() {\n"
TIMED = """		use std::sync::{Arc, Mutex};
		struct Late {
			model: Copies,
			at: Option<Vec<Event>>,
			last: Arc<Mutex<Vec<Event>>>,
		}
		impl History for Late {
			type Event = Event;
			type Observation = (<Copies as History>::Observation, bool);

			fn events(&self, events: &[Event], seen: &Self::Observation, out: &mut Vec<Event>) {
				self.model.events(events, &seen.0, out);
			}

			fn replay(&self, events: &[Event], cx: &mut ReplayCx) -> Result<Self::Observation, Disabled> {
				let seen = self.model.replay(events, cx)?;
				if self.at.is_none() {
					*self.last.lock().unwrap() = events.to_vec();
				}
				Ok((seen, self.at.as_deref() == Some(events)))
			}

			fn invariant(&self, seen: &Self::Observation) -> Result<(), &'static str> {
				if seen.1 { Err("Late") } else { self.model.invariant(&seen.0) }
			}

			fn quiet(&self, seen: &Self::Observation) -> Result<(), &'static str> {
				self.model.quiet(&seen.0)
			}
		}
		fn timed<H: History + Sync>(name: &str, search: klaw::Histories<H>) -> Result<klaw::Stats, klaw::Error<Vec<H::Event>>>
		where
			H::Event: Send + Sync,
		{
			let threads: usize = std::env::var("KLAW_THREADS").map_or(0, |n| n.parse().unwrap());
			let start = std::time::Instant::now();
			let checked = match std::num::NonZeroUsize::new(threads) {
				None => search.check(),
				Some(threads) => search.threads(threads).check(),
			}
			.map(|report| report.stats);
			eprintln!("KLAW {name} {:.4} {checked:?}", start.elapsed().as_secs_f64());
			checked
		}
		if std::env::var_os("KLAW_LATE").is_some() {
			let last = Arc::new(Mutex::new(Vec::new()));
			let stats = klaw::history(Late { model, at: None, last: last.clone() }).up_to(depth).check().unwrap().stats;
			let at = Some(last.lock().unwrap().clone());
			assert_eq!(at.as_ref().map(Vec::len), Some(depth));
			timed("late", klaw::history(Late { model, at, last }).up_to(depth)).unwrap_err();
			return stats;
		}
		match timed(&format!("{source:?}-{depth}-{warm}"), klaw::history(model).up_to(depth)) {
"""
# The sweeps' names above, by CSV column.
NAMES = {"cold": "Expiring-5-false", "warm": "Expiring-5-true", "late": "late"}


def build(work):
	"""Build MoQ's integration tests against this checkout's klaw, returning the test binary."""
	moq = work / "moq"
	if moq.exists():
		shutil.rmtree(moq)
	with urlopen(f"https://codeload.github.com/moq-dev/moq/tar.gz/{MOQ}") as response:
		with tarfile.open(fileobj=response, mode="r|gz") as tar:
			tar.extractall(work, filter=source_file)
	next(work.glob("moq-*")).rename(moq)
	# A path, as the released version MoQ asks for would not accept a patch to this one.
	manifest = moq / "Cargo.toml"
	manifest.write_text(replace_once(
		manifest.read_text(encoding="utf-8"), 'klaw = "0.6.0"\n', f"klaw = {{ path = {json.dumps(str(ROOT))} }}\n", "Cargo.toml",
	), encoding="utf-8")
	tests = moq / "rs" / "moq-net" / "tests" / "integration" / "publisher_accounting.rs"
	source = tests.read_text(encoding="utf-8")
	for old, new in (*PORT, (CHECK, TIMED)):
		source = replace_once(source, old, new, tests.name)
	tests.write_text(source, encoding="utf-8")
	built = subprocess.run(
		(
			"cargo", "test", "-p", "moq-net", "--features", "async", "--test", "integration", "--no-run",
			"--message-format", "json",
		),
		cwd=moq, env=dict(os.environ, CARGO_TARGET_DIR=str(work / "target")), stdout=subprocess.PIPE, text=True, check=True,
	)
	messages = (json.loads(line) for line in built.stdout.splitlines() if line.startswith("{"))
	(binary,) = {message["executable"] for message in messages if message.get("executable")}
	return binary, moq / "rs" / "moq-net"


def timed(args, cwd, threads, late):
	"""Run `args`, returning its wall and CPU seconds and each named check's seconds and result."""
	before = resource.getrusage(resource.RUSAGE_CHILDREN)
	start = time.monotonic()
	env = dict(os.environ, KLAW_THREADS=str(threads), **({"KLAW_LATE": "1"} if late else {}))
	ran = subprocess.run(args, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
	wall = time.monotonic() - start
	after = resource.getrusage(resource.RUSAGE_CHILDREN)
	if ran.returncode:
		raise SystemExit(f"{ran.stdout[-4000:]}\ntests failed on {threads} threads")
	cpu = after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime
	checks = {name: (seconds, result) for name, seconds, result in re.findall(r"KLAW (\S+) ([\d.]+) (.*)", ran.stdout)}
	return round(wall, 2), round(cpu, 2), {kind: checks[name] for kind, name in NAMES.items() if name in checks}


def main():
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument("--runs", type=int, default=5, help="alternating runs of each case")
	args = parser.parse_args()
	work = ROOT / ".tmp" / "klaw-history-expiry"
	work.mkdir(parents=True, exist_ok=True)
	binary, cwd = build(work.resolve())
	writer = csv.writer(sys.stdout, lineterminator="\n")
	writer.writerow(("case", "cores", "threads", "run", "wall_seconds", "cpu_seconds", "cold_seconds", "warm_seconds", "late_seconds"))
	cores = os.cpu_count()
	results = {}
	for run in range(1, args.runs + 1):
		order = 1 if run % 2 else -1
		cases = [(sweep, cores, threads) for sweep in SWEEPS for threads in (0, 2, 4, 8, 16)]
		cases += [("late", cores, threads) for threads in (0, 8)]
		# The whole binary on every core, and confined to a workstation's 16.
		cases += [("suite", limit, threads) for limit in sorted({cores, min(cores, 16)}) for threads in (0, 8)]
		for case, limit, threads in cases[::order]:
			sweep = SWEEPS[0] if case == "late" else case
			chosen = () if case == "suite" else ("--exact", f"publisher_accounting::parity::{sweep}")
			wall, cpu, checks = timed(
				("taskset", "-c", f"0-{limit - 1}", binary, "--nocapture", f"--test-threads={limit}", *chosen),
				cwd, threads, case == "late",
			)
			for kind, (_, result) in checks.items():
				if results.setdefault(kind, result) != result:
					raise SystemExit(f"{kind} on {threads} threads: {result}, not {results[kind]}")
			writer.writerow((case, limit, threads, run, wall, cpu, *(checks.get(kind, ("",))[0] for kind in NAMES)))
			sys.stdout.flush()


if __name__ == "__main__":
	main()
