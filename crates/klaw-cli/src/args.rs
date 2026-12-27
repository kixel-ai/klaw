//! Reads the command line.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use klaw_trace::Format;

const HELP: &str = "\
Read the klaw.trace.v1 JSON files that klaw-trace exports.

Usage:
  klaw trace diff <file.json> [--format ansi|markdown|compact] [--witness <name>]
  klaw trace summary <file.json> [--json]
  klaw trace view <file.json> [--out <report.html>] [--open]
  klaw trace validate <file.json>
  klaw trace step <file.json> <index|last> [--witness <name>] [--format ansi|markdown|compact] [--json]

Use `-` as the file to read JSON from standard input. `view -` requires
`--out <file>` or `--open`. Long options also accept `--flag=value`, and
`klaw --version` / `klaw -V` print the version. Run `klaw trace <command> --help`
for more on one. After `--`, an argument that starts with `-` is a file.

Exits with 0 on success whatever the trace's verdict, 1 for an I/O error, an
invalid trace, or a missing witness or step, and 2 for incorrect arguments.
";

const DIFF: &str = "\
Print what each step changed and emitted, and where a lasso repeats.

Usage: klaw trace diff <file.json> [--format ansi|markdown|compact] [--witness <name>]

  --format ansi      colored, the default in a terminal
  --format markdown  for a pull request or issue
  --format compact   one plain line for each step, the default elsewhere
  --witness <name>   print only the named witness path
";

const SUMMARY: &str = "\
Print the verdict, broken rule, bounds, counts, and the events that get there.
Replay them with `klaw::walk` for a Machine, or `History::replay` for a History.

Usage: klaw trace summary <file.json> [--json]

  --json  print one JSON object
";

const VIEW: &str = "\
Write one HTML page that shows the trace and works offline, and print its path.

Usage: klaw trace view <file.json> [--out <report.html>] [--open]

  --out <report.html>  where to write, replacing any file there; by default the
                       trace's own path with the extension `html`, or a new
                       temporary file with --open
  --open               show the page in the browser, which on a Linux system with
                       no desktop environment may wait until it closes

Use `-` for standard input. With standard input, pass `--out` or `--open`.
";

const VALIDATE: &str = "\
Check that the file is a whole klaw.trace.v1 document whose parts agree, or say
where it is not.

Usage: klaw trace validate <file.json>
";

const STEP: &str = "\
Print one step's event, changes, outputs, tasks, flow, and full state.

Usage: klaw trace step <file.json> <index|last> [--witness <name>] [--format ansi|markdown|compact] [--json]

  --witness <name>   inspect the named witness path
  --format ansi      colored, the default in a terminal
  --format markdown  for a pull request or issue
  --format compact   plain text, the default elsewhere
  --json             print the step object as JSON, overriding --format
";

pub enum Request {
	Help(&'static str),
	Version,
	Run { input: Input, command: Command },
}

pub enum Input {
	File(PathBuf),
	Stdin,
}

pub enum Command {
	/// `format` is `None` where the output decides.
	Diff {
		format: Option<Format>,
		witness: Option<OsString>,
	},
	Summary {
		json: bool,
	},
	View {
		out: Option<PathBuf>,
		open: bool,
	},
	Validate,
	Step {
		index: StepIndex,
		format: Option<Format>,
		witness: Option<OsString>,
		json: bool,
	},
}

pub enum StepIndex {
	Index(usize),
	Last,
}

fn help_for(name: &OsStr) -> Result<&'static str, String> {
	match name.to_str() {
		Some("diff") => Ok(DIFF),
		Some("summary") => Ok(SUMMARY),
		Some("view") => Ok(VIEW),
		Some("validate") => Ok(VALIDATE),
		Some("step") => Ok(STEP),
		_ => Err(format!("unknown help target `{}`", name.display())),
	}
}

fn parse_format(value: OsString) -> Result<Format, String> {
	match value.to_str() {
		Some("ansi") => Ok(Format::Ansi),
		Some("markdown") => Ok(Format::Markdown),
		Some("compact") => Ok(Format::Compact),
		_ => Err(format!(
			"unknown format `{}`: expected ansi, markdown, or compact",
			value.display()
		)),
	}
}

fn option_value(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<OsString, String> {
	args.next()
		.filter(|value| !value.as_encoded_bytes().starts_with(b"--"))
		.ok_or_else(|| format!("{flag} needs a value"))
}

/// Read the arguments after the program's name, or say what is wrong with them.
pub fn parse(args: Vec<OsString>) -> Result<Request, String> {
	let mut args = args.into_iter();
	let Some(group) = args.next() else {
		return Err("expected a command".to_owned());
	};
	match group.to_str() {
		Some("--version" | "-V") => return Ok(Request::Version),
		Some("--help" | "-h") => return Ok(Request::Help(HELP)),
		Some("help") => {
			let Some(target) = args.next() else {
				return Ok(Request::Help(HELP));
			};
			if matches!(target.to_str(), Some("--help" | "-h")) {
				return Ok(Request::Help(HELP));
			}
			if target == OsStr::new("trace") {
				return match args.next() {
					Some(target) if matches!(target.to_str(), Some("--help" | "-h")) => Ok(Request::Help(HELP)),
					Some(target) => help_for(&target).map(Request::Help),
					None => Ok(Request::Help(HELP)),
				};
			}
			return Err(format!("unknown help target `{}`", target.display()));
		}
		Some("trace") => {}
		_ => return Err(format!("unknown command `{}`", group.display())),
	}

	let name = args.next().ok_or("expected diff, summary, view, validate, or step")?;
	if matches!(name.to_str(), Some("--help" | "-h")) {
		return Ok(Request::Help(HELP));
	}
	if name == OsStr::new("help") {
		return match args.next() {
			Some(target) if matches!(target.to_str(), Some("--help" | "-h")) => Ok(Request::Help(HELP)),
			Some(target) => help_for(&target).map(Request::Help),
			None => Ok(Request::Help(HELP)),
		};
	}
	let (help, mut command) = match name.to_str() {
		Some("diff") => (
			DIFF,
			Command::Diff {
				format: None,
				witness: None,
			},
		),
		Some("summary") => (SUMMARY, Command::Summary { json: false }),
		Some("view") => (VIEW, Command::View { out: None, open: false }),
		Some("validate") => (VALIDATE, Command::Validate),
		Some("step") => (
			STEP,
			Command::Step {
				index: StepIndex::Last,
				format: None,
				witness: None,
				json: false,
			},
		),
		_ => return Err(format!("unknown command `trace {}`", name.display())),
	};

	let mut file = None;
	let mut step = None;
	let mut positional_only = false;
	while let Some(arg) = args.next() {
		if positional_only || !arg.as_encoded_bytes().starts_with(b"-") {
			if matches!(command, Command::Step { .. }) && file.is_some() {
				if step.is_some() {
					return Err(format!("unexpected argument `{}`", arg.display()));
				}
				step = Some(arg);
				continue;
			}
			if file.is_some() {
				return Err(format!("unexpected argument `{}`", arg.display()));
			}
			file = Some(Input::File(arg.into()));
			continue;
		}
		if arg == OsStr::new("-") {
			if file.is_some() {
				return Err(format!("unexpected argument `{}`", arg.display()));
			}
			file = Some(Input::Stdin);
			continue;
		}
		if arg == OsStr::new("--") {
			positional_only = true;
			continue;
		}
		if arg == OsStr::new("--help") || arg == OsStr::new("-h") {
			return Ok(Request::Help(help));
		}

		let raw = arg.as_encoded_bytes();
		if let Some(value) = raw.strip_prefix(b"--format=") {
			let value = parse_format(os_string(value))?;
			let given = match &mut command {
				Command::Diff { format, .. } | Command::Step { format, .. } => format.replace(value).is_some(),
				_ => {
					return Err(format!(
						"unknown flag `{}` for `trace {}`",
						arg.display(),
						name.display()
					));
				}
			};
			if given {
				return Err("--format is given twice".to_owned());
			}
			continue;
		}
		if let Some(value) = raw.strip_prefix(b"--out=") {
			if value.is_empty() {
				return Err("--out needs a non-empty path".to_owned());
			}
			let given = match &mut command {
				Command::View { out, .. } => out.replace(os_string(value).into()).is_some(),
				_ => {
					return Err(format!(
						"unknown flag `{}` for `trace {}`",
						arg.display(),
						name.display()
					));
				}
			};
			if given {
				return Err("--out is given twice".to_owned());
			}
			continue;
		}
		if let Some(value) = raw.strip_prefix(b"--witness=") {
			let given = match &mut command {
				Command::Diff { witness, .. } | Command::Step { witness, .. } => {
					witness.replace(os_string(value)).is_some()
				}
				_ => {
					return Err(format!(
						"unknown flag `{}` for `trace {}`",
						arg.display(),
						name.display()
					));
				}
			};
			if given {
				return Err("--witness is given twice".to_owned());
			}
			continue;
		}

		let given = match (arg.to_str(), &mut command) {
			(Some("--format"), Command::Diff { format, .. } | Command::Step { format, .. }) => format
				.replace(parse_format(option_value(&mut args, "--format")?)?)
				.is_some(),
			(Some("--witness"), Command::Diff { witness, .. } | Command::Step { witness, .. }) => {
				witness.replace(option_value(&mut args, "--witness")?).is_some()
			}
			(Some("--json"), Command::Summary { json } | Command::Step { json, .. }) => std::mem::replace(json, true),
			(Some("--out"), Command::View { out, .. }) => {
				let value = option_value(&mut args, "--out")?;
				if value.is_empty() {
					return Err("--out needs a non-empty path".to_owned());
				}
				out.replace(value.into()).is_some()
			}
			(Some("--open"), Command::View { open, .. }) => std::mem::replace(open, true),
			_ => {
				return Err(format!(
					"unknown flag `{}` for `trace {}`",
					arg.display(),
					name.display()
				));
			}
		};
		if given {
			return Err(format!("{} is given twice", arg.display()));
		}
	}

	let input = file.ok_or("expected a trace file")?;
	if matches!(
		(&input, &command),
		(Input::Stdin, Command::View { out: None, open: false })
	) {
		return Err("cannot infer an output file for standard input: pass --out or --open".to_owned());
	}
	if let Command::Step { index, .. } = &mut command {
		let token = step.ok_or("expected a step index or `last`")?;
		*index = match token.to_str() {
			Some("last") => StepIndex::Last,
			Some(token) => token.parse().map(StepIndex::Index).map_err(|_| {
				format!(
					"invalid step index `{}`: expected a non-negative integer or `last`",
					token
				)
			})?,
			None => {
				return Err(format!(
					"invalid step index `{}`: expected a non-negative integer or `last`",
					token.display()
				));
			}
		};
	}
	Ok(Request::Run { input, command })
}

fn os_string(bytes: &[u8]) -> OsString {
	#[cfg(unix)]
	{
		use std::os::unix::ffi::OsStringExt as _;
		OsString::from_vec(bytes.to_vec())
	}
	#[cfg(not(unix))]
	{
		OsString::from(String::from_utf8_lossy(bytes).into_owned())
	}
}
