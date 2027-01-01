"""The benchmark figures klaw.kixel.me shows, drawn as HTML from the runs recorded in bench/compare/."""

import sys
from html import escape
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "bench"))

from charts import COMMIT, NEWER_THAN, fmt_bytes, medians

compare = medians("compare/results.csv", ("case", "tool"))
scaling = medians("compare/scaling.csv", ("checker", "matching"))

CASES = {
	"credit-streams": "SendCreditStreams",
	"credit-four": "SendCredit, 4 groups",
	"abp": "Alternating bit",
}
THREADS = (1, 2, 4, 8)


def seconds(run):
	return f"{run['sec']:#.3g} s"


def count(states):
	return f"{states / 1e6:.2f}M" if states >= 1e6 else f"{states / 1e3:.0f}k"


def rate(run):
	return count(run["sps"])


def memory(run):
	return fmt_bytes(run["rss"])


def per_state(run):
	return f"{run['bps']:.0f} B"


def span(run):
	return f"{run['fastest']:#.3g}–{run['slowest']:#.3g}"


def bars(title, note, groups, measure, describe, shared=True):
	"""A card of labeled groups, each `(label, [(series, name, run)])`, with bars as long as `measure`.

	Groups share a scale unless `shared` is false, where only the bars within a group compare.
	"""
	top = max(run[measure] for _, rows in groups for _, _, run in rows)
	html = f'<figure class="bars"><figcaption><strong>{escape(title)}</strong> <span>{escape(note)}</span></figcaption>'
	for label, rows in groups:
		full = top if shared else max(run[measure] for _, _, run in rows)
		html += f'<div class="group"><h4>{escape(label)}</h4>'
		for series, name, run in rows:
			tip = f"{seconds(run)} ({span(run)}) · {memory(run)}"
			html += (
				f'<div class="bar {series}"><span class="name">{escape(name)}</span>'
				f'<span class="track"><span class="fill" style="width:{run[measure] / full:.2%}"></span></span>'
				f'<span class="value">{describe(run)}</span><span class="tip" aria-hidden="true">{tip}</span></div>'
			)
		html += "</div>"
	return html + "</figure>"


def vs_tlc():
	def rows(check, digest, tlc):
		runs = (compare[("credit-streams", f"{tool}-1")] for tool in (check, digest, tlc))
		return list(zip(("exact", "digest", "other"), ("klaw, exact", "klaw, 128-bit", "TLC, 64-bit"), runs))

	safety = rows("klaw-exact", "klaw-check", "tlc-safety")
	live = rows("klaw-exact-live", "klaw-live", "tlc-live")
	card = bars("Search time, 1 thread", "lower is better", [("Safety", safety), ("Liveness", live)], "sec", seconds, shared=False)
	peak = bars("Peak memory, 1 thread", "lower is better", [("Liveness", live)], "rss", memory)
	return card + peak


def vs_stateright():
	def groups(threads):
		names = (("exact", "klaw, exact", "klaw-exact"), ("digest", "klaw, 128-bit", "klaw-check"), ("other", "Stateright", "stateright"))
		return [
			(f"{title}, {count(compare[(case, 'klaw-exact-1')]['states'])} states", [
				(series, name, compare[(case, f"{tool}-{threads}")]) for series, name, tool in names
			])
			for case, title in CASES.items()
		]

	return (
		bars("States per second, 1 thread", "higher is better", groups(1), "sps", rate)
		+ bars("States per second, 8 threads", "higher is better", groups(8), "sps", rate)
		+ bars("Memory per state, 1 thread", "lower is better", groups(1), "bps", per_state)
	)


def scale():
	"""Throughput by thread count on a linear axis, so a straight line is perfect scaling."""
	width, height, left, right, top, bottom = 480, 300, 46, 104, 14, 44
	series = [
		("digest", "128-bit", [scaling[(f"threads-{n}", "128")] for n in THREADS]),
		("exact", "exact", [scaling[(f"threads-{n}", "exact")] for n in THREADS]),
	]
	step = 5e6
	peak = (max(run["sps"] for _, _, runs in series for run in runs) // step + 1) * step

	def x(threads):
		return left + (width - left - right) * (threads - 1) / (THREADS[-1] - 1)

	def y(sps):
		return height - bottom - (height - bottom - top) * sps / peak

	parts = []
	for tick in range(int(peak / step) + 1):
		at = y(tick * step)
		parts.append(f'<path class="rule" d="M{left} {at:.1f}H{x(THREADS[-1]):.1f}"/>')
		parts.append(f'<text class="tick end" x="{left - 9}" y="{at + 4:.1f}">{tick * step / 1e6:.0f}{"M" if tick else ""}</text>')
	for n in THREADS:
		parts.append(f'<text class="tick middle" x="{x(n):.1f}" y="{height - bottom + 20}">{n}</text>')
	middle = (x(THREADS[0]) + x(THREADS[-1])) / 2
	parts.append(f'<text class="tick middle" x="{middle:.1f}" y="{height - 4}">threads</text>')
	for name, label, runs in series:
		points = [(x(n), y(run["sps"])) for n, run in zip(THREADS, runs)]
		parts.append(f'<path class="line {name}" d="M{"L".join(f"{a:.1f} {b:.1f}" for a, b in points)}"/>')
		parts += [f'<circle class="{name}" cx="{a:.1f}" cy="{b:.1f}" r="5"/>' for a, b in points]
		a, b = points[-1]
		parts.append(f'<text class="amount" x="{a + 14:.1f}" y="{b:.1f}">{rate(runs[-1])}/s</text>')
		parts.append(f'<text class="tick" x="{a + 14:.1f}" y="{b + 18:.1f}">{label}</text>')
	# Hovering a thread count reads out every series there. The table below has the same numbers.
	for i, n in enumerate(THREADS):
		edges = [x(THREADS[max(i - 1, 0)]), x(n), x(THREADS[min(i + 1, len(THREADS) - 1)])]
		start, end = (edges[0] + edges[1]) / 2 - (14 if i == 0 else 0), (edges[1] + edges[2]) / 2 + (14 if i == 3 else 0)
		box = min(max(x(n) - 76, 0), width - 152)
		readout = "".join(
			f'<path class="line {name}" d="M{box + 12:.1f} {top + 34 + 18 * row}h12"/>'
			f'<text class="amount" x="{box + 31:.1f}" y="{top + 38 + 18 * row}">{rate(runs[i])}/s</text>'
			f'<text class="tick end" x="{box + 142:.1f}" y="{top + 38 + 18 * row}">{seconds(runs[i])}</text>'
			for row, (name, _, runs) in enumerate(series)
		)
		parts.append(
			f'<g class="probe"><rect class="hit" x="{start:.1f}" y="0" width="{end - start:.1f}" height="{height - bottom}"/>'
			f'<g class="readout"><path class="cross" d="M{x(n):.1f} {top}V{height - bottom}"/>'
			f'<rect class="box" x="{box:.1f}" y="{top}" width="152" height="64" rx="8"/>'
			f'<text class="tick" x="{box + 12:.1f}" y="{top + 19}">{n} thread{"s" * (n > 1)}</text>{readout}</g></g>'
		)
	title = "; ".join(f"{label} from {rate(runs[0])} to {rate(runs[-1])}" for _, label, runs in series)
	return (
		f'<svg class="plot" viewBox="0 0 {width} {height}" fill="none" role="img" '
		f'aria-label="States per second on 1 to {THREADS[-1]} threads: {title}">{"".join(parts)}</svg>'
	)


def table():
	"""Every run the figures draw, and the eight-thread and liveness runs they leave out."""
	tools = {
		"klaw-exact": ("klaw, exact", "Safety"),
		"klaw-check": ("klaw, 128-bit", "Safety"),
		"stateright": ("Stateright, 64-bit", "Safety"),
		"tlc-safety": ("TLC, 64-bit", "Safety"),
		"klaw-exact-live": ("klaw, exact", "Liveness"),
		"klaw-live": ("klaw, 128-bit", "Liveness"),
		"tlc-live": ("TLC, 64-bit", "Liveness"),
	}

	def row(name, check, threads, run):
		cells = (check, threads, f"{seconds(run)} <small>({span(run)})</small>", rate(run), memory(run))
		return f'<tr><th scope="row">{name}</th>' + "".join(f"<td>{cell}</td>" for cell in cells) + "</tr>"

	def group(title, rows):
		return f'<tbody><tr class="model"><th scope="rowgroup" colspan="6">{title}</th></tr>{"".join(rows)}</tbody>'

	body = ""
	for case, title in CASES.items():
		rows = [
			row(name, check, n, compare[(case, f"{tool}-{n}")])
			for tool, (name, check) in tools.items()
			for n in THREADS
			if (case, f"{tool}-{n}") in compare
		]
		body += group(f"{title}, {compare[(case, 'klaw-exact-1')]['states']:,} states", rows)
	rows = [
		row(name, "Safety", n, scaling[(f"threads-{n}", matching)])
		for matching, name in (("exact", "klaw, exact"), ("128", "klaw, 128-bit"))
		for n in THREADS
	]
	body += group(f"Scaling runs on {CASES['credit-four']}, parallel search at every thread count", rows)
	heads = "".join(f'<th scope="col">{head}</th>' for head in ("Checker", "Check", "Threads", "Search time", "States/s", "Memory"))
	return f"<table><thead><tr>{heads}</tr></thead>{body}</table>"


def values():
	"""The numbers the page's prose quotes."""
	exact, live, tlc, tlc_live = (
		compare[("credit-streams", tool)] for tool in ("klaw-exact-1", "klaw-exact-live-1", "tlc-safety-1", "tlc-live-1")
	)
	one, eight = scaling[("threads-1", "exact")], scaling[("threads-8", "exact")]
	digest = scaling[("threads-8", "128")]
	memory_share = max(exact["rss"] / tlc["rss"], live["rss"] / tlc_live["rss"])
	return {
		"bench.states": f"{exact['states']:,}",
		"bench.seconds": f"{exact['sec']:#.3g}",
		"bench.safety": f"{exact['sps'] / tlc['sps']:.0f}×",
		"bench.liveness": f"{live['sps'] / tlc_live['sps']:.0f}×",
		"bench.memory": f"{memory_share:.1%}",
		"bench.commit": COMMIT,
		"bench.short": COMMIT[:7],
		"bench.newer-than": NEWER_THAN,
		"bench.big-states": f"{digest['states'] / 1e6:.2f} million",
		"bench.big-seconds": f"{digest['sec']:#.2g}",
		"bench.one": f"{one['sps'] / 1e6:.2f}",
		"bench.eight": f"{eight['sps'] / 1e6:.2f}",
	}


def blocks():
	return {"vs-tlc": vs_tlc(), "vs-stateright": vs_stateright(), "scale": scale(), "measurements": table()}
