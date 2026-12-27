//! Runs `klaw` on traces that klaw-trace exports.

use std::ffi::OsStr;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::process::Stdio;

use klaw::{Disabled, Fair, Fairness, Machine, Property, Step};
use klaw_trace::{Exporter, Format};

/// A sender retrying a packet over a link that may lose it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Link {
	in_flight: bool,
	acked: bool,
	/// The most losses that keep the invariant.
	allowed: u8,
	lost: u8,
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
	Send,
	Deliver,
	Lose,
}

impl Machine for Link {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([Event::Send, Event::Deliver, Event::Lose]);
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		match event {
			Event::Send if !self.in_flight && !self.acked => {
				cx.emit(|| "arm timer");
				cx.mutate().in_flight = true;
			}
			Event::Deliver if self.in_flight => {
				let next = cx.mutate();
				next.in_flight = false;
				next.acked = true;
			}
			Event::Lose if self.in_flight => {
				let next = cx.mutate();
				next.in_flight = false;
				next.lost = (next.lost + 1).min(2);
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.acked { Ok(()) } else { Err("GaveUp") }
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.lost > self.allowed {
			Err("FewLosses")
		} else {
			Ok(())
		}
	}
}

impl Fair for Link {
	type Class = ();

	fn fairness(&self, _: &Event, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

fn link(allowed: u8) -> Link {
	Link {
		in_flight: false,
		acked: false,
		allowed,
		lost: 0,
	}
}

fn broken() -> String {
	let result = klaw::checker(link(0)).check();
	Exporter::new(&result).model_name("link").to_json()
}

fn lasso() -> String {
	klaw_trace::to_json(&klaw::checker(link(2)).live(&[Property::eventually("Acked", |link: &Link| link.acked)]))
}

fn witnesses() -> String {
	klaw_trace::to_json(&klaw::checker(link(2)).cover("acked", |link| link.acked).check())
}

fn mapped() -> String {
	r#"{"format":"klaw.trace.v1","outcome":"violation","rule":"Bad","violation_kind":"invariant","actors":["a","b"],"path":{"kind":"trace","stem":1},"steps":[{"index":0,"segment":"stem","event":null,"state":{"debug":"Net { peers: {1: Peer { ready: false }}, seen: {x} }","fields":{"$type":"Net","peers":{"$entries":{"1":{"$type":"Peer","ready":false}}},"seen":{"$entries":{"x":null}}}},"diff":[],"outputs":[],"tasks":[{"id":100,"role":"background","state":"ready","orphaned":false}]},{"index":1,"segment":"stem","event":"Go","state":{"debug":"Net { peers: {1: Peer { ready: true }}, seen: {x} }","fields":{"$type":"Net","peers":{"$entries":{"1":{"$type":"Peer","ready":true}}},"seen":{"$entries":{"x":null}}}},"diff":[{"path":"peers[\"1\"].ready","op":"changed","before":false,"after":true}],"outputs":["done"],"tasks":[{"id":100,"role":"background","state":"done","orphaned":false}],"flow":[{"from":"a","to":"b","label":"ping","dropped":false}]}]}"#.to_owned()
}

fn exceeded() -> String {
	klaw_trace::to_json(&klaw::checker(link(2)).max_states(2).check())
}

fn uncovered() -> String {
	let checker = klaw::checker(link(2));
	klaw_trace::to_json(
		&checker
			.cover("acked", |link| link.acked)
			.cover("lost thrice", |link| link.lost == 3)
			.check(),
	)
}

/// A new directory for one test's files.
fn directory(test: &str) -> PathBuf {
	let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{test}-{}", std::process::id()));
	let _ = fs::remove_dir_all(&path);
	fs::create_dir_all(&path).unwrap();
	path
}

fn save(directory: &Path, name: &str, json: &str) -> PathBuf {
	let path = directory.join(name);
	fs::write(&path, json).unwrap();
	path
}

struct Ran {
	code: Option<i32>,
	out: String,
	err: String,
}

fn command(args: &[&dyn AsRef<OsStr>]) -> Command {
	let mut command = Command::new(env!("CARGO_BIN_EXE_klaw"));
	command.args(args.iter().map(|arg| arg.as_ref()));
	command
}

fn run(mut command: Command) -> Ran {
	let output = command.output().unwrap();
	Ran {
		code: output.status.code(),
		out: String::from_utf8(output.stdout).unwrap(),
		err: String::from_utf8(output.stderr).unwrap(),
	}
}

fn run_stdin(args: &[&dyn AsRef<OsStr>], json: &str) -> Ran {
	let mut command = command(args);
	command
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	let mut child = command.spawn().unwrap();
	child.stdin.take().unwrap().write_all(json.as_bytes()).unwrap();
	let output = child.wait_with_output().unwrap();
	Ran {
		code: output.status.code(),
		out: String::from_utf8(output.stdout).unwrap(),
		err: String::from_utf8(output.stderr).unwrap(),
	}
}

/// Run a command that must succeed, returning what it prints.
fn ok(args: &[&dyn AsRef<OsStr>]) -> String {
	let ran = run(command(args));
	assert_eq!((ran.code, ran.err.as_str()), (Some(0), ""), "{}", ran.out);
	ran.out
}

/// Run a command that must fail with `code` before printing anything, returning its error.
fn fails(code: i32, args: &[&dyn AsRef<OsStr>]) -> String {
	let ran = run(command(args));
	assert_eq!((ran.code, ran.out.as_str()), (Some(code), ""), "{}", ran.err);
	assert!(ran.err.starts_with("error: "), "{}", ran.err);
	ran.err
}

#[test]
fn diff() {
	let directory = directory("diff");
	for (name, json) in [
		("broken", broken()),
		("lasso", lasso()),
		("witnesses", witnesses()),
		("exceeded", exceeded()),
		("uncovered", uncovered()),
	] {
		let file = save(&directory, name, &json);
		for (flag, format) in [
			("ansi", Format::Ansi),
			("markdown", Format::Markdown),
			("compact", Format::Compact),
		] {
			let expected = klaw_trace::format_diff(&json, format).unwrap();
			assert_eq!(ok(&[&"trace", &"diff", &file, &"--format", &flag]), expected);
			assert_eq!(ok(&[&"trace", &"diff", &"--format", &flag, &file]), expected);
		}
		// This is no terminal.
		assert_eq!(
			ok(&[&"trace", &"diff", &file]),
			klaw_trace::format_diff(&json, Format::Compact).unwrap()
		);
	}
	let text = ok(&[&"trace", &"diff", &directory.join("broken")]);
	assert!(
		text.contains("1: Send | in_flight: false → true | emits \"arm timer\"\n"),
		"{text}"
	);
	assert!(
		text.contains("2: Lose | in_flight: true → false | lost: 0 → 1\n"),
		"{text}"
	);
	assert!(ok(&[&"trace", &"diff", &directory.join("lasso")]).contains("repeat forever"));
}

#[test]
fn summary() {
	let directory = directory("summary");
	let summary = |json: &str| ok(&[&"trace", &"summary", &save(&directory, "trace.json", json)]);

	let text = summary(&broken());
	let start = "model: link\nverdict: FewLosses broken after 2 steps\nrule: FewLosses\nkind: invariant\nstats: ";
	let events = "\nevents:\n  \
		0: Link { in_flight: false, acked: false, allowed: 0, lost: 0 }\n  \
		1: Send\n  \
		2: Lose\n";
	assert!(text.starts_with(start) && text.ends_with(events), "{text}");
	// The events are what `klaw::walk` takes to break the same rule.
	let error = klaw::walk(link(0)).run([Event::Send, Event::Lose]).unwrap_err();
	assert_eq!(error.rule(), Some("FewLosses"));

	let text = summary(&lasso());
	assert!(text.contains("\nkind: liveness\n"), "{text}");
	assert!(text.contains("\n  then these repeat forever:\n"), "{text}");

	let text = summary(&witnesses());
	assert!(text.starts_with("verdict: Every rule holds\nstats: "), "{text}");
	assert!(text.contains("\nwitness acked:\n  0: Link {"), "{text}");
	assert!(text.ends_with("\n  1: Send\n  2: Deliver\n"), "{text}");
	assert!(!text.contains("events:"), "{text}");

	let text = summary(&exceeded());
	assert!(text.contains("\nbound: states 2\nlevels: 1 1"), "{text}");

	let text = summary(&uncovered());
	assert!(
		text.starts_with("verdict: Every rule holds, but no state covers: lost thrice\n"),
		"{text}"
	);
	assert!(text.contains("\nreached: acked at depth 2\n"), "{text}");
}

#[test]
fn summary_json() {
	let directory = directory("summary-json");
	let summary = |json: &str| ok(&[&"trace", &"summary", &"--json", &save(&directory, "trace.json", json)]);

	let json = summary(&broken());
	assert!(
		json.starts_with(
			r#"{"verdict":"FewLosses broken after 2 steps","model":"link","outcome":"violation","rule":"FewLosses","violation_kind":"invariant","stats":{"#
		),
		"{json}"
	);
	assert!(
		json.ends_with(concat!(
			r#""path":{"kind":"trace","stem":2},"#,
			r#""initial":"Link { in_flight: false, acked: false, allowed: 0, lost: 0 }","#,
			r#""events":["Send","Lose"],"witnesses":[]}"#,
			"\n"
		)),
		"{json}"
	);

	let json = summary(&witnesses());
	assert!(
		json.contains(
			r#""path":{"kind":"none"},"initial":null,"events":[],"witnesses":[{"name":"acked","initial":"Link"#
		),
		"{json}"
	);
	assert!(json.ends_with("\"events\":[\"Send\",\"Deliver\"]}]}\n"), "{json}");
	assert!(summary(&exceeded()).contains(r#""bound":{"kind":"states","limit":2},"levels":[1,1"#));
	assert!(summary(&uncovered()).contains(r#""missing":["lost thrice"],"reached":[{"name":"acked","depth":2}]"#));
}

#[test]
fn view() {
	let directory = directory("view");
	let json = lasso();
	let page = klaw_trace::render_html(&json).unwrap();
	let file = save(&directory, "lasso.klaw-trace.json", &json);

	// Beside the trace by default.
	let beside = directory.join("lasso.klaw-trace.html");
	assert_eq!(ok(&[&"trace", &"view", &file]), format!("{}\n", beside.display()));
	assert_eq!(fs::read_to_string(&beside).unwrap(), page);

	// Where it says, over what was there.
	let out = save(&directory, "report.html", "old");
	assert_eq!(
		ok(&[&"trace", &"view", &file, &"--out", &out]),
		format!("{}\n", out.display())
	);
	assert_eq!(fs::read_to_string(&out).unwrap(), page);

	let nowhere = directory.join("missing").join("report.html");
	let error = fails(1, &[&"trace", &"view", &file, &"--out", &nowhere]);
	assert!(error.contains("missing"), "{error}");
}

#[test]
fn view_keeps_the_trace() {
	let directory = directory("view-keeps");
	let json = broken();
	let file = save(&directory, "trace.html", &json);
	fs::create_dir(directory.join("sub")).unwrap();
	let alias = directory.join("sub").join("..").join("trace.html");
	fails(1, &[&"trace", &"view", &file]);
	fails(1, &[&"trace", &"view", &file, &"--out", &alias]);
	assert_eq!(fs::read_to_string(&file).unwrap(), json);
}

#[cfg(unix)]
#[test]
fn view_opens() {
	use std::os::unix::fs::PermissionsExt as _;

	let directory = directory("view-opens");
	let json = broken();
	let page = klaw_trace::render_html(&json).unwrap();
	let file = save(&directory, "broken.json", &json);
	let bin = directory.join("bin");
	let temporary = directory.join("tmp");
	fs::create_dir(&bin).unwrap();
	fs::create_dir(&temporary).unwrap();
	let run = |args: &[&dyn AsRef<OsStr>]| {
		let mut command = command(args);
		// Relative paths start here, and the opener is only ever the one below.
		command
			.current_dir(&directory)
			.env("PATH", &bin)
			.env("TMPDIR", &temporary);
		run(command)
	};

	let ran = run(&[&"trace", &"view", &file, &"--open"]);
	assert_eq!(ran.code, Some(1));
	assert!(ran.err.contains("here to open it with"), "{}", ran.err);

	let opener = |script: &str| {
		for name in ["open", "xdg-open"] {
			let path = save(&bin, name, &format!("#!/bin/sh\n{script}\n"));
			fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
		}
	};
	opener("printf 'opened %s' \"$1\"");
	let ran = run(&[&"trace", &"view", &file, &"--open"]);
	assert_eq!((ran.code, ran.err.as_str()), (Some(0), ""));
	let (path, opened) = ran.out.split_once('\n').unwrap();
	assert_eq!(opened, format!("opened {path}"));
	assert!(Path::new(path).starts_with(&temporary), "{path}");
	assert_eq!(fs::read_to_string(path).unwrap(), page);
	assert!(!directory.join("broken.html").exists());

	let mut stdin_view = command(&[&"trace", &"view", &"-", &"--open"]);
	stdin_view
		.current_dir(&directory)
		.env("PATH", &bin)
		.env("TMPDIR", &temporary)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	let mut child = stdin_view.spawn().unwrap();
	child.stdin.take().unwrap().write_all(json.as_bytes()).unwrap();
	let output = child.wait_with_output().unwrap();
	assert_eq!(
		output.status.code(),
		Some(0),
		"{}",
		String::from_utf8_lossy(&output.stderr)
	);
	let output = String::from_utf8(output.stdout).unwrap();
	let (path, opened) = output.split_once('\n').unwrap();
	assert_eq!(opened, format!("opened {path}"));
	assert!(Path::new(path).starts_with(&temporary), "{path}");
	assert_eq!(fs::read_to_string(path).unwrap(), page);

	// A name that starts like a flag reaches the opener as a path.
	let ran = run(&[&"trace", &"view", &file, &"--open", &"--out", &"-report.html"]);
	assert_eq!(ran.code, Some(0), "{}", ran.err);
	assert!(ran.out.starts_with("-report.html\nopened /"), "{}", ran.out);
	assert_eq!(fs::read_to_string(directory.join("-report.html")).unwrap(), page);

	opener("exit 3");
	let ran = run(&[&"trace", &"view", &file, &"--open"]);
	assert_eq!(ran.code, Some(1));
	assert!(ran.err.contains("could not open it: exit status: 3"), "{}", ran.err);
}

#[test]
fn validate() {
	let directory = directory("validate");
	for json in [broken(), lasso(), witnesses(), exceeded(), uncovered()] {
		let file = save(&directory, "valid.json", &json);
		assert_eq!(
			ok(&[&"trace", &"validate", &file]),
			format!("{}: valid klaw.trace.v1\n", file.display())
		);
	}
}

#[test]
fn every_command_refuses_a_malformed_trace() {
	let directory = directory("malformed");
	let broken = broken();
	let lasso = lasso();
	let corrupt = |json: &str, from: &str, to: &str| {
		assert!(json.contains(from), "no {from} in {json}");
		json.replacen(from, to, 1)
	};
	for json in [
		String::new(),
		broken[..broken.len() / 2].to_owned(),
		corrupt(&broken, "klaw.trace.v1", "klaw.trace.v2"),
		corrupt(&broken, r#""outcome""#, r#""extra":0,"outcome""#),
		// A change that does not lead to the next state.
		corrupt(
			&broken,
			r#""before":false,"after":true"#,
			r#""before":true,"after":false"#,
		),
		// A cycle that starts elsewhere than its stem ends.
		corrupt(&lasso, r#""cycle_entry_step":"#, r#""cycle_entry_step":1"#),
	] {
		let file = save(&directory, "malformed.json", &json);
		let expected = klaw_trace::validate(&json).unwrap_err();
		for command in ["diff", "summary", "view", "validate"] {
			assert_eq!(
				fails(1, &[&"trace", &command, &file]),
				format!("error: {}: {expected}\n", file.display())
			);
		}
		assert_eq!(
			fails(1, &[&"trace", &"step", &file, &"0"]),
			format!("error: {}: {expected}\n", file.display())
		);
		assert!(!directory.join("malformed.html").exists());
	}
	// Text from the trace holds no terminal codes.
	let json = corrupt(&broken, r#""outcome""#, r#""\u001b[2J":0,"outcome""#);
	let error = fails(1, &[&"trace", &"validate", &save(&directory, "codes.json", &json)]);
	assert!(error.ends_with("unknown member `\\u{1b}[2J`\n"), "{error}");
	for command in ["diff", "summary", "view", "validate"] {
		let error = fails(1, &[&"trace", &command, &directory.join("absent.json")]);
		assert!(error.contains("absent.json"), "{error}");
	}
}

#[test]
fn help() {
	for args in [&["--help"][..], &["-h"], &["help"], &["trace", "--help"]] {
		let args: Vec<&dyn AsRef<OsStr>> = args.iter().map(|arg| arg as _).collect();
		let text = ok(&args);
		for command in ["diff", "summary", "view", "validate"] {
			assert!(text.contains(&format!("klaw trace {command} <file.json>")), "{text}");
		}
		assert!(text.contains("klaw trace step <file.json> <index|last>"), "{text}");
	}
	for (command, flags) in [
		("diff", &["--format"][..]),
		("summary", &["--json"]),
		("view", &["--out", "--open"]),
		("validate", &[]),
		("step", &["--witness", "--format", "--json"]),
	] {
		let text = ok(&[&"trace", &command, &"--help"]);
		assert!(
			text.contains(&format!("Usage: klaw trace {command} <file.json>")),
			"{text}"
		);
		for flag in ["--help", "-h"] {
			assert_eq!(ok(&[&"trace", &command, &"trace.json", &flag]), text);
		}
		assert!(flags.iter().all(|flag| text.contains(flag)), "{text}");
	}
}

#[test]
fn dash_prefixed_files() {
	let directory = directory("dashes");
	let json = broken();
	let page = klaw_trace::render_html(&json).unwrap();
	let diff = klaw_trace::format_diff(&json, Format::Markdown).unwrap();
	let ok = |args: &[&dyn AsRef<OsStr>]| {
		let mut command = command(args);
		command.current_dir(&directory);
		let ran = run(command);
		assert_eq!((ran.code, ran.err.as_str()), (Some(0), ""), "{}", ran.out);
		ran.out
	};

	// Everything after `--` is a file, even what is a flag before it.
	for name in ["-trace.json", "--bad.json", "-h", "--help", "--format", "--", "-"] {
		save(&directory, name, &json);
		assert_eq!(
			ok(&[&"trace", &"validate", &"--", &name]),
			format!("{name}: valid klaw.trace.v1\n")
		);
		assert_eq!(ok(&[&"trace", &"diff", &"--format", &"markdown", &"--", &name]), diff);
	}

	// A flag's value is no request for help.
	save(&directory, "trace.json", &json);
	fs::remove_file(directory.join("-h")).unwrap();
	assert_eq!(ok(&[&"trace", &"view", &"trace.json", &"--out", &"-h"]), "-h\n");
	assert_eq!(fs::read_to_string(directory.join("-h")).unwrap(), page);

	assert_eq!(ok(&[&"trace", &"view", &"--", &"-trace.json"]), "-trace.html\n");
	assert_eq!(fs::read_to_string(directory.join("-trace.html")).unwrap(), page);
}

#[test]
fn wrong_arguments() {
	let directory = directory("arguments");
	let file = save(&directory, "trace.json", &broken());
	let file = file.to_str().unwrap();
	for (args, reason) in [
		(&[][..], "expected a command"),
		(&["check"], "unknown command `check`"),
		(&["trace"], "expected diff, summary, view, validate, or step"),
		(&["trace", "show", file], "unknown command `trace show`"),
		(&["trace", "diff"], "expected a trace file"),
		(&["trace", "diff", file, file], "unexpected argument"),
		(&["trace", "diff", file, "--format"], "--format needs a value"),
		(&["trace", "diff", file, "--format", "html"], "unknown format `html`"),
		(
			&["trace", "diff", file, "--format", "ansi", "--format", "ansi"],
			"--format is given twice",
		),
		(
			&["trace", "diff", file, "--json"],
			"unknown flag `--json` for `trace diff`",
		),
		(&["trace", "summary", file, "--json", "--json"], "--json is given twice"),
		(&["trace", "summary", file, "--open"], "unknown flag `--open`"),
		(
			&["trace", "view", "-"],
			"cannot infer an output file for standard input: pass --out or --open",
		),
		(&["trace", "view", file, "--out"], "--out needs a value"),
		(&["trace", "view", file, "--out", "--open"], "--out needs a value"),
		(&["trace", "view", file, "--out", "--help"], "--out needs a value"),
		(&["trace", "view", "--out", "--", file], "--out needs a value"),
		(&["trace", "diff", file, "--format", "-h"], "unknown format `-h`"),
		(&["trace", "diff", "--"], "expected a trace file"),
		(&["trace", "diff", file, "--", "--help"], "unexpected argument `--help`"),
		(&["trace", "diff", "--", file, "-x"], "unexpected argument `-x`"),
		(&["trace", "view", file, "-o"], "unknown flag `-o`"),
		(&["trace", "validate", file, "--strict"], "unknown flag `--strict`"),
	] {
		let args: Vec<&dyn AsRef<OsStr>> = args.iter().map(|arg| arg as _).collect();
		let error = fails(2, &args);
		assert!(error.contains(reason), "{error}");
	}
	assert!(!directory.join("trace.html").exists());
}

#[test]
fn stdin_and_equals_flags() {
	let directory = directory("stdin");
	let json = broken();
	let ran = run_stdin(&[&"trace", &"diff", &"-", &"--format=markdown"], &json);
	assert_eq!((ran.code, ran.err.as_str()), (Some(0), ""));
	assert!(ran.out.contains("broken after"), "{}", ran.out);
	let ran = run_stdin(&[&"trace", &"summary", &"-"], &json);
	assert_eq!((ran.code, ran.err.as_str()), (Some(0), ""));
	assert!(ran.out.contains("verdict: FewLosses"), "{}", ran.out);
	let ran = run_stdin(&[&"trace", &"validate", &"-"], &json);
	assert_eq!((ran.code, ran.err.as_str()), (Some(0), ""));
	assert!(ran.out.starts_with("<stdin>: valid"), "{}", ran.out);
	let ran = run_stdin(&[&"trace", &"step", &"-", &"last", &"--json"], &json);
	assert_eq!((ran.code, ran.err.as_str()), (Some(0), ""));
	assert!(ran.out.contains(r#""index":2"#), "{}", ran.out);

	let mut view_command = command(&[&"trace", &"view", &"-", &"--out=report.html"]);
	view_command
		.current_dir(&directory)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	let mut child = view_command.spawn().unwrap();
	child.stdin.take().unwrap().write_all(json.as_bytes()).unwrap();
	let output = child.wait_with_output().unwrap();
	assert_eq!(
		output.status.code(),
		Some(0),
		"{}",
		String::from_utf8_lossy(&output.stderr)
	);
	assert_eq!(String::from_utf8(output.stdout).unwrap(), "report.html\n");
	assert!(directory.join("report.html").exists());

	let trace = save(&directory, "trace.json", &json);
	let ran = run(command(&[&"trace", &"diff", &"--format=markdown", &trace]));
	assert_eq!((ran.code, ran.err.as_str()), (Some(0), ""));
	assert!(ran.out.contains("FewLosses broken"), "{}", ran.out);
	let trace = save(&directory, "trace2.json", &json);
	let ran = run(command(&[&"trace", &"view", &trace, &"--out="]));
	assert_eq!(ran.code, Some(2));
	assert!(ran.err.contains("--out needs a non-empty path"), "{}", ran.err);
}

#[test]
fn version_help_witness_and_step() {
	let directory = directory("step");
	let json = klaw_trace::to_json(
		&klaw::checker(link(2))
			.cover("acked", |link| link.acked)
			.cover("lost", |link| link.lost > 0)
			.check(),
	);
	let file = save(&directory, "witnesses.json", &json);
	let version = format!("klaw {}\n", env!("CARGO_PKG_VERSION"));
	assert_eq!(ok(&[&"--version"]), version);
	assert_eq!(ok(&[&"-V"]), version);
	assert!(ok(&[&"help", &"trace", &"diff"]).contains("--witness"));
	assert!(ok(&[&"trace", &"help", &"step"]).contains("<index|last>"));
	let error = fails(2, &[&"help", &"bogus"]);
	assert!(error.contains("unknown help target `bogus`"), "{error}");
	assert!(ok(&[&"help", &"--help"]).contains("Usage:"));
	assert!(ok(&[&"trace", &"help", &"--help"]).contains("Usage:"));

	let selected = ok(&[&"trace", &"diff", &file, &"--witness", &"acked", &"--format=compact"]);
	assert!(selected.contains("Witness: acked"), "{selected}");
	assert!(!selected.contains("Witness: lost"), "{selected}");
	let error = fails(1, &[&"trace", &"diff", &file, &"--witness", &"missing"]);
	assert!(error.contains("available witnesses: acked, lost"), "{error}");

	let text = ok(&[&"trace", &"step", &file, &"0", &"--witness=acked", &"--format=compact"]);
	assert!(text.contains("index 0") && text.contains("state:"), "{text}");
	let json_step = ok(&[&"trace", &"step", &file, &"last", &"--witness", &"acked", &"--json"]);
	assert!(json_step.contains(r#""event":"Deliver""#), "{json_step}");
	assert_eq!(
		ok(&[
			&"trace",
			&"step",
			&file,
			&"last",
			&"--witness=acked",
			&"--format=markdown",
			&"--json"
		]),
		json_step
	);
	let error = fails(1, &[&"trace", &"step", &file, &"99", &"--witness", &"acked"]);
	assert!(error.contains("valid range 0..=2"), "{error}");
}

#[test]
fn step_renders_the_whole_tree_and_lanes() {
	let directory = directory("mapped-step");
	let file = save(&directory, "mapped.json", &mapped());
	let text = ok(&[&"trace", &"step", &file, &"1", &"--format=compact"]);
	assert!(text.contains("index 1  segment stem  event Go"), "{text}");
	assert!(text.contains("peers[\"1\"].ready: false → true"), "{text}");
	assert!(text.contains("100: background done"), "{text}");
	assert!(text.contains("a → b: ping"), "{text}");
	assert!(
		text.contains("Net {\n  peers: {\n    1: Peer {\n      ready: true"),
		"{text}"
	);
	assert!(!text.contains("$type") && !text.contains("$entries"), "{text}");
	let markdown = ok(&[&"trace", &"step", &file, &"1", &"--format=markdown"]);
	assert!(markdown.contains("**index 1  segment stem  event** `Go`"), "{markdown}");
	for section in ["diff", "outputs", "tasks", "flow", "state"] {
		assert!(markdown.contains(&format!("\n\n**{section}**\n")), "{markdown}");
	}
	assert!(markdown.contains("```text\nNet {"), "{markdown}");
	assert!(markdown.ends_with("}\n```\n"), "{markdown}");
}
