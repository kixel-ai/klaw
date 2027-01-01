"""Stage the public files for klaw.kixel.me: the vector logo in assets/klaw.svg, the code and state graphs of
examples/job_cancel.rs, which tests/site_graph.rs exports, the live models of site/wasm, the benchmark figures
site/benchmarks.py draws, the releases in CHANGELOG.md, and the plain-text docs agents read."""

import json
import os
import re
import shutil
import subprocess
import tempfile
import tomllib
from datetime import date
from html import escape
from pathlib import Path
from xml.etree import ElementTree as ET

import benchmarks

site = Path(__file__).resolve().parent
root = site.parent
out = root / ".tmp/klaw-site"
if out.exists():
	shutil.rmtree(out)
out.mkdir(parents=True)

# Keep the deployed asset self-describing. The release workflow checks this readback against
# the commit and package version it just published, while local checks can diagnose stale output.
version = tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]
commit = os.environ.get("KLAW_SITE_COMMIT")
if not commit:
	commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=root, check=True, capture_output=True, text=True).stdout.strip()
if not commit:
	raise ValueError("git returned an empty commit for the site deployment metadata")
(out / "deploy.json").write_text(json.dumps({"commit": commit, "version": version}, sort_keys=True) + "\n")

# Only publish the assets we ship, even when the checkout has local files.
for name in ("site.js", "worker.js", "style.css", "night.png", "og.png", "robots.txt", "sitemap.xml"):
	shutil.copyfile(site / name, out / name)
(out / "fonts").mkdir()
for family in ("JetBrainsMono", "SpaceGrotesk"):
	for suffix in (".woff2", "-OFL.txt"):
		name = Path("fonts") / (family + suffix)
		shutil.copyfile(site / name, out / name)


def crate_docs():
	"""The crate's root docs as Markdown, showing the example lines rustdoc hides."""
	docs, fenced = [], False
	for line in (root / "src/lib.rs").read_text().splitlines():
		if not line.startswith("//!"):
			break
		line = line.removeprefix("//!").removeprefix(" ")
		if line.startswith("```"):
			# A bare opening fence is Rust, as rustdoc reads it.
			line = "```rust" if line == "```" and not fenced else line
			fenced = not fenced
		elif fenced and (line == "#" or line.startswith("# ")):
			line = line[2:]
		docs.append(line)
	if not docs or fenced:
		raise ValueError("Expected src/lib.rs to start with the crate's docs")
	return "\n".join(docs)


# Agents read these as they are. The full text joins only sources that `just ci` compiles.
llms, skill = root / "llms.txt", root / "skills/klaw/SKILL.md"
shutil.copyfile(llms, out / "llms.txt")
shutil.copyfile(skill, out / "SKILL.md")
full = [llms.read_text(), skill.read_text(), f"# Crate documentation\n\n{crate_docs()}"]
for path in sorted((root / "examples").glob("*.rs")):
	full.append(f"# examples/{path.name}\n\n```rust\n{path.read_text().strip()}\n```")
(out / "llms-full.txt").write_text("\n\n---\n\n".join(part.strip() for part in full) + "\n")

logo = root / "assets/klaw.svg"
shutil.copyfile(logo, out / "klaw.svg")

# Draw only the crab from the lockup. The sticker outline stays on the wordmark.
svg = "http://www.w3.org/2000/svg"
xlink = "http://www.w3.org/1999/xlink"
ET.register_namespace("", svg)
ET.register_namespace("xlink", xlink)
defs = ET.parse(logo).find(f"{{{svg}}}defs")
if defs is None or defs.find(".//*[@id='crab']") is None:
	raise ValueError(f"Missing #crab in {logo}")
icon = ET.Element(f"{{{svg}}}svg", width="258", height="220", viewBox="-5 -7 258 220")
icon.append(defs)
ET.SubElement(icon, f"{{{svg}}}use", {f"{{{xlink}}}href": "#crab"})
ET.ElementTree(icon).write(out / "crab.svg", encoding="utf-8")

example = root / "examples/job_cancel.rs"
TOKEN = re.compile(
	r"""(?P<comment>//.*)|(?P<string>"[^"]*")|(?P<type>\b[A-Z]\w*)"""
	r"""|(?P<keyword>\b(?:as|async|await|bool|const|else|enum|false|fn|for|if|impl|in|let|loop|match|move|mut|pub"""
	r"""|ref|return|self|static|str|struct|true|type|u8|use|usize|where|while)\b)"""
)


def snippet(path):
	"""The marked Rust source, highlighting the line below site:fix."""
	source = path.read_text().splitlines()
	markers = [i for i, line in enumerate(source) if line.strip().startswith("// site:")]
	if [source[i].strip() for i in markers] != ["// site:start", "// site:fix", "// site:end"]:
		raise ValueError(f"Expected site:start, site:fix and site:end in {path}")
	start, fix, end = markers
	if fix + 1 >= end or "fixed" not in source[fix + 1].lower():
		raise ValueError(f"Expected the line below site:fix to say what is fixed in {path}")

	def highlight(line):
		html, end = "", 0
		for token in TOKEN.finditer(line):
			html += escape(line[end : token.start()])
			html += f'<span class="{token.lastgroup}">{escape(token[0])}</span>'
			end = token.end()
		return html + escape(line[end:])

	# Each line is a block, so the newline stays inside it to keep copied code on separate lines.
	return "".join(
		f'<span class="line{" fix" if i == fix + 1 else ""}">{highlight(source[i])}\n</span>'
		for i in range(start + 1, end)
		if i != fix
	)


WIDTH = 344  # The figure's width on a 390px phone, so text there is about its nominal size.
GAP = 56  # Between levels, for two staggered rows of event labels.
LINE = 13


def graph(run, title, hidden):
	"""Draw a search as SVG, one row per breadth-first level."""
	nodes, edges = run["nodes"], run["edges"]
	path = run["violation"]["path"] if run["violation"] else []
	on_path = {edges[i][end] for i in path for end in ("from", "to")}
	bad = edges[path[-1]]["to"] if path else None
	levels = [[] for _ in range(max(node["depth"] for node in nodes) + 1)]
	for i, node in enumerate(nodes):
		levels[node["depth"]].append(i)

	x, y, height, rows = {}, {}, {}, []
	top = 4
	for level in levels:
		# Order a level by where its states' parents are, which keeps the edges from crossing.
		def parents(i, level=level):
			above = [x[edge["from"]] for edge in edges if edge["to"] == i and edge["from"] in x]
			return sum(above) / len(above) if above else 0

		row = max(len(nodes[i]["flags"]) or 1 for i in level) * LINE + 11
		for column, i in enumerate(sorted(level, key=parents)):
			x[i] = WIDTH * (column + 0.5) / len(level)
			y[i] = top + row / 2
			height[i] = (len(nodes[i]["flags"]) or 1) * LINE + 11
		rows.append((top, top + row))
		top += row + GAP

	def box(i, name=""):
		return f'<rect{name} x="{x[i] - 41:.1f}" y="{y[i] - height[i] / 2:.1f}" width="82" height="{height[i]}" rx="7"/>'

	shapes, labels = [], {}
	for i, edge in enumerate(edges):
		a, b = edge["from"], edge["to"]
		down = 1 if y[b] > y[a] else -1
		lean = (x[b] - x[a]) * 0.12
		x1, y1 = x[a] + lean, y[a] + down * height[a] / 2
		x2, y2 = x[b] - lean, y[b] - down * (height[b] / 2 + 2)
		length = ((x2 - x1) ** 2 + (y2 - y1) ** 2) ** 0.5
		ux, uy = (x2 - x1) / length * 5, (y2 - y1) / length * 5
		head = f"M{x2 - ux - uy:.1f} {y2 - uy + ux:.1f}L{x2:.1f} {y2:.1f}L{x2 - ux + uy:.1f} {y2 - uy - ux:.1f}"
		shapes.append(f'<path d="M{x1:.1f} {y1:.1f}L{x2:.1f} {y2:.1f}"/><path d="{head}"/>')
		upper = min(nodes[a]["depth"], nodes[b]["depth"])
		if abs(nodes[a]["depth"] - nodes[b]["depth"]) != 1:
			raise ValueError(f"Cannot draw an edge that does not join neighboring levels: {edge}")
		labels.setdefault(upper, []).append((x1 + x2, i, (x1, y1, x2, y2)))
	for upper, row in labels.items():
		for column, (_, i, (x1, y1, x2, y2)) in enumerate(sorted(row)):
			at = rows[upper][1] + GAP * (0.68 if column % 2 else 0.34)
			across = x1 + (x2 - x1) * (at - y1) / (y2 - y1)
			shapes[i] += f'<text x="{across:.1f}" y="{at + 3:.1f}">{escape(edges[i]["event"])}</text>'

	svg = []
	for i, edge in enumerate(edges):
		at = nodes[edge["from"]]["depth"] + 1
		names = "edge" + " joins" * edge["joins"] + " path" * (i in path)
		svg.append(f'<g class="{names}" style="--at:{at}">{shapes[i]}</g>')
	for i, node in enumerate(nodes):
		names = "node" + " path" * (i in on_path) + " bad" * (i == bad)
		flags = node["flags"] or ["initial"]
		first = y[i] - (len(flags) - 1) * LINE / 2 + 3.5
		text = "".join(
			f'<text x="{x[i]:.1f}" y="{first + line * LINE:.1f}">{escape(flag)}</text>' for line, flag in enumerate(flags)
		)
		svg.append(f'<g class="{names}" style="--at:{node["depth"]}">{box(i)}{text}</g>')
	for edge in edges:
		if edge["joins"]:
			at = nodes[edge["from"]]["depth"] + 1
			svg.append(box(edge["to"], f' class="ring" style="--at:{at}"'))
	return (
		f'<svg class="graph" viewBox="0 0 {WIDTH} {top - GAP + 4}" fill="none" role="img" '
		f'aria-label="{escape(title)}"{" hidden" if hidden else ""}>{"".join(svg)}</svg>'
	)


def runs():
	"""Both searches: each graph and its verdict. The page's script reveals the fixed graph."""
	command = ["cargo", "test", "--locked", "--quiet", "--test", "site_graph"]
	command += ["--", "export_json", "--ignored", "--exact"]
	# A fresh directory, so a run that writes nothing fails here instead of reading an old graph.
	with tempfile.TemporaryDirectory(dir=root / ".tmp") as scratch:
		file = Path(scratch) / "graph.json"
		subprocess.run(command, cwd=root, check=True, env={**os.environ, "KLAW_SITE_GRAPH_OUT": str(file)})
		results = json.loads(file.read_text())
	broken, fixed = results["broken"], results["fixed"]
	if broken["violation"] is None or fixed["violation"] is not None:
		raise ValueError("Expected a violation in the broken run and none in the fixed run")

	def end(run):
		return max(node["depth"] for node in run["nodes"]) + 1

	rule, path = escape(broken["violation"]["rule"]), broken["violation"]["path"]
	trace = ""
	for step, i in enumerate(path, 1):
		edge = broken["edges"][i]
		flags = escape(" + ".join(broken["nodes"][edge["to"]]["flags"]))
		names = ' class="bad"' if step == len(path) else ""
		trace += f'<li{names} style="--step:{step}">{step}. {escape(edge["event"])} <span>{flags}</span></li>'
	states = len(broken["nodes"])
	title = f"Graph of the {states} states klaw reaches, with the {len(path)}-step path to {rule} in red"
	html = f"""<div class="run broken" data-run="broken" style="--end:{end(broken)}">
{graph(broken, title, hidden=False)}
<p class="verdict"><strong>{rule} broken after {len(path)} steps.</strong> klaw reached {states} states and returns the shortest path:</p>
<ol class="trace">{trace}</ol>
</div>
"""
	states, steps = len(fixed["nodes"]), len(fixed["edges"])
	title = f"Graph of all {states} states of the fixed job, none breaking a rule"
	html += f"""<div class="run fixed" data-run="fixed" style="--end:{end(fixed)}">
{graph(fixed, title, hidden=True)}
<p class="verdict"><strong>With the fix, every order passes.</strong> klaw checked all {states} states and {steps} steps between them.</p>
</div>"""
	return html


# A maintainer's budget for what a visitor downloads to play.
MAX_WASM = 500 * 1024
# What rustc emits for the target, and so what every browser that runs its output has.
WASM_FEATURES = "bulk-memory multivalue mutable-globals nontrapping-float-to-int reference-types sign-ext".split()


def playground():
	"""Build site/wasm for the browser into the staged site."""
	target = Path(os.environ.get("CARGO_TARGET_DIR", root / ".tmp/target-site")).resolve()
	# Panic messages name source files, so keep this host's paths out of what we publish.
	home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
	sysroot = subprocess.run(["rustc", "--print", "sysroot"], check=True, capture_output=True, text=True).stdout.strip()
	# rustc expands some standard-library panic locations through rust-src. Give it a
	# sysroot inside the checkout: mbx resolves a symlink before mapping a flag, so
	# link only lib, keeping the directory named in both flags local to the project.
	local = root / ".tmp/klaw-sysroot"
	local.mkdir(exist_ok=True)
	lib = local / "lib"
	lib.unlink(missing_ok=True)
	lib.symlink_to(Path(sysroot) / "lib", target_is_directory=True)
	paths = {home: "/cargo", root: "/klaw", local: "/rust"}
	flags = [f"--sysroot={local}", *(f"--remap-path-prefix={path}={name}" for path, name in paths.items())]
	command = ["cargo", "rustc", "--locked", "--release", "--manifest-path", str(site / "wasm/Cargo.toml")]
	# Only the cdylib: with the rlib beside it, Cargo skips link-time optimization.
	command += ["--lib", "--crate-type", "cdylib", "--target", "wasm32-unknown-unknown", "--target-dir", str(target)]
	subprocess.run(command, cwd=root, check=True, env={**os.environ, "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags)})
	built, staged = target / "wasm32-unknown-unknown/release/klaw_playground.wasm", out / "klaw_playground.wasm"
	if shutil.which("wasm-opt"):
		features = [f"--enable-{feature}" for feature in WASM_FEATURES]
		subprocess.run(["wasm-opt", "-Oz", "--converge", *features, str(built), "-o", str(staged)], check=True)
	else:
		print("wasm-opt is not on PATH, so the module is larger than it need be: `nix develop` has it")
		shutil.copyfile(built, staged)
	wasm = staged.read_bytes()
	if len(wasm) >= MAX_WASM:
		raise ValueError(f"{staged.name} is {len(wasm):,} bytes, not under {MAX_WASM:,}")
	for path in (root, Path.home(), home, sysroot, "/nix/store"):
		if str(path).encode() in wasm:
			raise ValueError(f"{staged.name} names {path}, a path of this host")
	print(f"{staged.name}: {len(wasm):,} bytes")


def models():
	"""The marked code of each live model, for the page's script to show."""
	files = sorted(path for path in (site / "wasm/src/models").glob("*.rs") if path.name != "mod.rs")
	return "\n".join(
		f'<template data-code="{path.stem}" data-file="{path.relative_to(root)}">{snippet(path)}</template>'
		for path in files
	)


# The page shows this many of the newest releases and links to the rest.
RELEASES = 4


def releases():
	"""The newest releases, each by the summary that opens its section of CHANGELOG.md."""
	log = (root / "CHANGELOG.md").read_text()
	sections = re.findall(r"^## \[(\d+\.\d+\.\d+)\] - (\S+)\n(.*?)(?=^## |\Z)", log, re.MULTILINE | re.DOTALL)[:RELEASES]
	if not sections or sections[0][0] != version:
		raise ValueError(f"Expected CHANGELOG.md to open with {version}")
	html = ""
	for number, day, body in sections:
		summary = " ".join(body.strip().split("\n\n")[0].split())
		if not summary or summary.startswith(("#", "-", "|", "`" * 3)):
			raise ValueError(f"Expected {number} in CHANGELOG.md to open with a summary")
		summary = re.sub(r"`([^`]+)`", r"<code>\1</code>", escape(summary, quote=False))
		when = date.fromisoformat(day)
		html += (
			f'<article><h3>{number}</h3><time datetime="{day}">{when:%B} {when.day}, {when.year}</time><p>{summary}</p>'
			f'<a class="text-link" href="https://github.com/kixel-ai/klaw/releases/tag/v{number}" '
			f'aria-label="Release notes for {number}">Release notes <svg aria-hidden="true"><use href="#external"/></svg></a></article>'
		)
	return html


playground()
page = (site / "index.html").read_text()
values = {"version": version, **benchmarks.values()}
if unused := values.keys() - set(re.findall(r"\{\{ (\S+) \}\}", page)):
	raise ValueError(f"site/index.html does not use {sorted(unused)}")
page = re.sub(r"\{\{ (\S+) \}\}", lambda match: escape(values[match[1]]), page)
blocks = {"code": snippet(example), "runs": runs(), "models": models(), "releases": releases(), **benchmarks.blocks()}
for name, html in blocks.items():
	placeholder = f"<!-- build:{name} -->"
	if page.count(placeholder) != 1:
		raise ValueError(f"Expected one {placeholder} in site/index.html")
	page = page.replace(placeholder, html)
(out / "index.html").write_text(page)
