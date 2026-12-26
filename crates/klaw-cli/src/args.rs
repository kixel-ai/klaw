//! Reads the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use klaw_trace::Format;

const HELP: &str = "\
Read the klaw.trace.v1 JSON files that klaw-trace exports.

Usage:
  klaw trace diff <file.json> [--format ansi|markdown|compact]
  klaw trace summary <file.json> [--json]
  klaw trace view <file.json> [--out <report.html>] [--open]
  klaw trace validate <file.json>

Run `klaw trace <command> --help` for more on one. After `--`, an argument that
starts with `-` is a file.

Exits with 0 on success whatever the trace's verdict, 1 when a file cannot be
read, written, or opened or is not a valid trace, and 2 when the arguments are
wrong.
";

const DIFF: &str = "\
Print what each step changed and emitted, and where a lasso repeats.

Usage: klaw trace diff <file.json> [--format ansi|markdown|compact]

  --format ansi      colored, the default in a terminal
  --format markdown  for a pull request or issue
  --format compact   one plain line for each step, the default elsewhere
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
";

const VALIDATE: &str = "\
Check that the file is a whole klaw.trace.v1 document whose parts agree, or say
where it is not.

Usage: klaw trace validate <file.json>
";

pub enum Request {
	Help(&'static str),
	Run { file: PathBuf, command: Command },
}

pub enum Command {
	/// `format` is `None` where the output decides.
	Diff {
		format: Option<Format>,
	},
	Summary {
		json: bool,
	},
	View {
		out: Option<PathBuf>,
		open: bool,
	},
	Validate,
}

/// Read the arguments after the program's name, or say what is wrong with them.
pub fn parse(args: Vec<OsString>) -> Result<Request, String> {
	let mut args = args.into_iter();
	let mut next = |expected| args.next().ok_or_else(|| format!("expected {expected}"));
	let group = next("a command")?;
	match group.to_str() {
		Some("trace") => {}
		Some("--help" | "-h" | "help") => return Ok(Request::Help(HELP)),
		_ => return Err(format!("unknown command `{}`", group.display())),
	}
	let name = next("diff, summary, view, or validate")?;
	let (help, mut command) = match name.to_str() {
		Some("diff") => (DIFF, Command::Diff { format: None }),
		Some("summary") => (SUMMARY, Command::Summary { json: false }),
		Some("view") => (VIEW, Command::View { out: None, open: false }),
		Some("validate") => (VALIDATE, Command::Validate),
		Some("--help" | "-h" | "help") => return Ok(Request::Help(HELP)),
		_ => return Err(format!("unknown command `trace {}`", name.display())),
	};

	let mut file = None;
	let mut positional_only = false;
	while let Some(arg) = args.next() {
		if positional_only || !arg.as_encoded_bytes().starts_with(b"-") {
			if file.is_some() {
				return Err(format!("unexpected argument `{}`", arg.display()));
			}
			file = Some(PathBuf::from(arg));
			continue;
		}
		let given = match (arg.to_str(), &mut command) {
			(Some("--"), _) => {
				positional_only = true;
				continue;
			}
			(Some("--help" | "-h"), _) => return Ok(Request::Help(help)),
			(Some("--format"), Command::Diff { format }) => {
				let value = args.next().ok_or("--format needs a value")?;
				let value = match value.to_str() {
					Some("ansi") => Format::Ansi,
					Some("markdown") => Format::Markdown,
					Some("compact") => Format::Compact,
					_ => {
						return Err(format!(
							"unknown format `{}`: expected ansi, markdown, or compact",
							value.display()
						));
					}
				};
				format.replace(value).is_some()
			}
			(Some("--json"), Command::Summary { json }) => std::mem::replace(json, true),
			(Some("--out"), Command::View { out, .. }) => {
				// Another flag is no value: `./--name` still names such a file.
				let value = args
					.next()
					.filter(|value| !value.as_encoded_bytes().starts_with(b"--"))
					.ok_or("--out needs a value")?;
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
	let file = file.ok_or("expected a trace file")?;
	Ok(Request::Run { file, command })
}
