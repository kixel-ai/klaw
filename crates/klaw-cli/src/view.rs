//! Writes a trace's page and shows it.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Failure, failed};

/// Write `page`, the page of the trace at `trace`, returning where.
pub fn write(trace: Option<&Path>, out: Option<PathBuf>, open: bool, page: &str) -> Result<PathBuf, Failure> {
	if out.is_none() && open {
		return temporary(trace.unwrap_or_else(|| Path::new("trace")), page);
	}
	let out = out.unwrap_or_else(|| {
		trace
			.expect("view from stdin requires --out or --open")
			.with_extension("html")
	});
	// The page must not replace its trace, by whatever name.
	if let Some(trace) = trace
		&& let (Ok(from), Ok(to)) = (fs::canonicalize(trace), fs::canonicalize(&out))
		&& from == to
	{
		return Err(failed(&out, "is the trace itself: name another file with --out"));
	}
	fs::write(&out, page).map_err(|error| failed(&out, error))?;
	Ok(out)
}

/// Write `page` to a new file that nothing deletes, since the browser reads it after this ends.
fn temporary(trace: &Path, page: &str) -> Result<PathBuf, Failure> {
	let mut name = trace.file_stem().unwrap_or_default().to_owned();
	// A clock before 1970 only makes the name less likely to be new.
	let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
	name.push(format!("-{}-{}.html", std::process::id(), now.as_nanos()));
	let path = std::env::temp_dir().join(name);
	// Others may write to this directory, so never follow or replace what is there.
	File::create_new(&path)
		.and_then(|mut file| file.write_all(page.as_bytes()))
		.map_err(|error| failed(&path, error))?;
	Ok(path)
}

/// Show the page at `path` with the platform's opener.
pub fn open(path: &Path) -> Result<(), Failure> {
	// Absolute, so that no name reads as a flag.
	let path = std::path::absolute(path).map_err(|error| failed(path, error))?;
	let mut opener = opener(&path);
	let program = opener.get_program().display().to_string();
	let status = opener.stdin(Stdio::null()).status();
	match status {
		Ok(status) if status.success() => Ok(()),
		Ok(status) => Err(failed(&path, format!("`{program}` could not open it: {status}"))),
		Err(error) if error.kind() == io::ErrorKind::NotFound => {
			Err(failed(&path, format!("no `{program}` here to open it with")))
		}
		Err(error) => Err(failed(&path, format!("`{program}`: {error}"))),
	}
}

#[cfg(windows)]
fn opener(path: &Path) -> Command {
	use std::os::windows::process::CommandExt as _;

	// `start` takes its first quoted argument as a title. Quoted by hand, as `cmd` splits at an `&`
	// that Rust would leave bare; no Windows path holds a quote.
	let mut line = std::ffi::OsString::from("/C start \"\" \"");
	line.push(path);
	line.push("\"");
	let mut command = Command::new("cmd");
	command.raw_arg(line);
	command
}

#[cfg(not(windows))]
fn opener(path: &Path) -> Command {
	let mut command = Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
	command.arg(path);
	command
}
