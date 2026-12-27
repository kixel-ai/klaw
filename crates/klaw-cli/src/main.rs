//! The `klaw` command, which reads `klaw.trace.v1` files. See `README.md`.

mod args;
mod view;

use std::ffi::OsString;
use std::io::{self, IsTerminal as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use args::{Command, Input, Request, StepIndex};
use klaw_trace::{Format, Summary};

/// Why a command did not do what it was asked.
enum Failure {
	/// The arguments are wrong.
	Usage(String),
	/// A file or what it holds is.
	Failed(String),
}

fn main() -> ExitCode {
	let args: Vec<OsString> = std::env::args_os().skip(1).collect();
	let (message, code) = match args::parse(args).map_err(Failure::Usage).and_then(run) {
		Ok(()) => return ExitCode::SUCCESS,
		Err(Failure::Usage(message)) => (format!("{message}\nSee `klaw --help`."), 2),
		Err(Failure::Failed(message)) => (message, 1),
	};
	// Nothing is left to tell of a closed standard error.
	let _ = writeln!(io::stderr(), "error: {message}");
	ExitCode::from(code)
}

fn run(request: Request) -> Result<(), Failure> {
	let (input, command) = match request {
		Request::Help(text) => return print(text),
		Request::Version => return print(concat!("klaw ", env!("CARGO_PKG_VERSION"), "\n")),
		Request::Run { input, command } => (input, command),
	};
	let (file, json, stdin) = match input {
		Input::File(file) => {
			let json = std::fs::read_to_string(&file).map_err(|error| failed(&file, error))?;
			(file, json, false)
		}
		Input::Stdin => {
			let mut json = String::new();
			io::stdin()
				.read_to_string(&mut json)
				.map_err(|error| failed(Path::new("<stdin>"), error))?;
			(PathBuf::from("<stdin>"), json, true)
		}
	};
	let invalid = |error| failed(&file, error);
	match command {
		Command::Diff { format, witness } => {
			let format = format.unwrap_or_else(|| {
				if io::stdout().is_terminal() {
					Format::Ansi
				} else {
					Format::Compact
				}
			});
			let witness = witness_name(witness)?;
			print(&klaw_trace::format_diff_witness(&json, format, witness.as_deref()).map_err(invalid)?)
		}
		Command::Summary { json: as_json } => {
			let summary = Summary::new(&json).map_err(invalid)?;
			if as_json {
				print(&format!("{}\n", summary.to_json()))
			} else {
				print(&summary.to_string())
			}
		}
		Command::View { out, open } => {
			let page = klaw_trace::render_html(&json).map_err(invalid)?;
			let trace = (!stdin).then_some(file.as_path());
			let path = view::write(trace, out, open, &page)?;
			print(&format!("{}\n", path.display()))?;
			if open { view::open(&path) } else { Ok(()) }
		}
		Command::Validate => {
			klaw_trace::validate(&json).map_err(invalid)?;
			print(&format!("{}: valid {}\n", file.display(), klaw_trace::FORMAT))
		}
		Command::Step {
			index,
			format,
			witness,
			json: as_json,
		} => {
			let witness = witness_name(witness)?;
			let index = match index {
				StepIndex::Index(index) => index,
				StepIndex::Last => klaw_trace::last_step(&json, witness.as_deref()).map_err(invalid)?,
			};
			if as_json {
				print(&format!(
					"{}\n",
					klaw_trace::step_json(&json, index, witness.as_deref()).map_err(invalid)?
				))
			} else {
				let format = format.unwrap_or_else(|| {
					if io::stdout().is_terminal() {
						Format::Ansi
					} else {
						Format::Compact
					}
				});
				print(&klaw_trace::format_step(&json, index, format, witness.as_deref()).map_err(invalid)?)
			}
		}
	}
}

fn witness_name(witness: Option<OsString>) -> Result<Option<String>, Failure> {
	let Some(witness) = witness else { return Ok(None) };
	witness
		.into_string()
		.map(Some)
		.map_err(|_| Failure::Usage("--witness needs a UTF-8 name".to_owned()))
}

fn failed(path: &Path, error: impl std::fmt::Display) -> Failure {
	Failure::Failed(format!("{}: {error}", path.display()))
}

/// Write to standard output, whose reader may stop early, as `head` does.
fn print(text: &str) -> Result<(), Failure> {
	let mut out = io::stdout().lock();
	match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
		Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
			Err(Failure::Failed(format!("standard output: {error}")))
		}
		_ => Ok(()),
	}
}
