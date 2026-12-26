"""Stage the public files for klaw.kixel.me: the vector logo in assets/klaw.svg, a benchmark chart, the code and
state graphs of examples/job_cancel.rs, which tests/site_graph.rs exports, and the plain-text docs
agents read, and klaw-trace's viewer."""

import json
import os
import re
import shutil
import subprocess
import tempfile
from html import escape
from pathlib import Path
from xml.etree import ElementTree as ET

site = Path(__file__).resolve().parent
root = site.parent
out = root / ".tmp/klaw-site"
if out.exists():
	shutil.rmtree(out)
out.mkdir(parents=True)

# Only publish the assets we ship, even when the checkout has local files.
for name in ("site.js", "style.css", "night.png", "og.png", "robots.txt", "sitemap.xml"):
	shutil.copyfile(site / name, out / name)
for name in ("viewer.js", "viewer.css"):
	shutil.copyfile(root / "crates/klaw-trace/assets" / name, out / name)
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
shutil.copyfile(root / "assets/charts/vs-tlc-dark.svg", out / "vs-tlc-dark.svg")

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
	r"""|(?P<keyword>\b(?:bool|const|false|fn|for|if|impl|let|match|mut|pub|return|self|static|str|struct|true|type)\b)"""
)


def code():
	"""The example's marked code as highlighted lines, with the line that fixes the bug marked."""
	parts = re.split(r"^// site:(start|end)\n", example.read_text(), flags=re.M)
	if parts[1::2] != ["start", "end"]:
		raise ValueError(f"Expected one site:start and then one site:end marker in {example}")
	lines = parts[2].rstrip().split("\n")
	if sum("if !FIXED" in line for line in lines) != 1:
		raise ValueError(f"Expected one `if !FIXED` line between the markers in {example}")

	def highlight(line):
		html, end = "", 0
		for token in TOKEN.finditer(line):
			html += escape(line[end : token.start()])
			html += f'<span class="{token.lastgroup}">{escape(token[0])}</span>'
			end = token.end()
		return html + escape(line[end:])

	# Each line is a block, so the newline stays inside it to keep copied code on separate lines.
	return "".join(
		f'<span class="line{" fix" if "if !FIXED" in line else ""}">{highlight(line)}\n</span>' for line in lines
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


page = (site / "index.html").read_text()
for name, html in (("code", code()), ("runs", runs())):
	placeholder = f"<!-- build:{name} -->"
	if page.count(placeholder) != 1:
		raise ValueError(f"Expected one {placeholder} in site/index.html")
	page = page.replace(placeholder, html)
(out / "index.html").write_text(page)
