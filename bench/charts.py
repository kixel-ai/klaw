#!/usr/bin/env python3
"""Generate dark and light SVG benchmark charts from the recorded runs under bench/."""

import csv
from pathlib import Path
import statistics
from collections import defaultdict

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "assets" / "charts"
COMPARE_CSV = "compare/results.csv"
SCALING_CSV = "compare/scaling.csv"
COMMIT = "0496f9457a9b4fa1eb22375ac6869744c4c4a71b"
KLAW = f"klaw @ {COMMIT[:7]}"
RUNS = 5
THREADS = (1, 2, 4, 8)

# The same inks contrast with the tracks on both GitHub themes and the site.
SERIES = {"klaw": "#ea580c", "other": "#778394"}


def thread_x(n, left, right):
	"""A linear axis: doubling the number of extra threads doubles the distance."""
	return left + (right - left) * (n - THREADS[0]) / (THREADS[-1] - THREADS[0])


def rate_ticks(runs):
	"""Leave headroom for the top point's label on both scaling charts."""
	step = 5_000_000
	return range(0, int(max(run["sps"] for run in runs)) + step + 1, step)


THEMES = {
	"dark": {
		**SERIES,
		"bg": "#0d1117",
		"card": "#161b22",
		"border": "#30363d",
		"text": "#f0f6fc",
		"muted": "#a9b4c0",
		"grid": "#30363d",
		"track": "#21262d",
		"badge_bg": "#2b1a10",
		"badge_border": "#7c2d12",
		"badge_text": "#fdba74",
	},
	"light": {
		**SERIES,
		"bg": "#ffffff",
		"card": "#f6f8fa",
		"border": "#d0d7de",
		"text": "#1f2328",
		"muted": "#59636e",
		"grid": "#d0d7de",
		"track": "#eaeef2",
		"badge_bg": "#fff7ed",
		"badge_border": "#fed7aa",
		"badge_text": "#c2410c",
	},
}

FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"
MONO = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace"


def esc(text):
	return (
		str(text)
		.replace("&", "&amp;")
		.replace("<", "&lt;")
		.replace(">", "&gt;")
		.replace('"', "&quot;")
	)


def medians(path, key):
	"""Return the median of each measure, and the range of times, over the runs sharing the columns `key` names."""
	rows = defaultdict(list)
	with (ROOT / "bench" / path).open(encoding="utf-8") as f:
		for r in csv.DictReader(f):
			rows[tuple(r[k] for k in key)].append(r)

	def median(rs, column):
		return statistics.median(float(r[column]) for r in rs)

	med = {}
	for k, rs in rows.items():
		if sorted(int(r["run"]) for r in rs) != list(range(1, RUNS + 1)):
			raise ValueError(f"{path}: expected runs 1–{RUNS} for {k}")
		times = [float(r["search_seconds" if "search_seconds" in r else "seconds"]) for r in rs]
		sec = statistics.median(times)
		rss = median(rs, "peak_rss_bytes")
		states = int(rs[0]["states"])
		med[k] = {
			"states": states,
			"sec": sec,
			"fastest": min(times),
			"slowest": max(times),
			"sps": median(rs, "states_per_second"),
			"rss": rss,
			"bps": rss / states,
		}
	return med


def fmt_sps(v):
	if v >= 1_000_000:
		return f"{v / 1_000_000:.2f}M/s"
	if v >= 10_000:
		return f"{v / 1_000:.0f}k/s"
	return f"{v / 1_000:.1f}k/s"


def fmt_bytes(v):
	if v >= 1024**3:
		return f"{v / 1024**3:.2f} GiB"
	return f"{v / 1024**2:.1f} MiB"


def pill_right(right_x, y, text, t):
	w = len(text) * 8 + 16
	x = right_x - w
	return (
		f'<rect x="{x}" y="{y}" width="{w}" height="20" rx="10" '
		f'fill="{t["badge_bg"]}" stroke="{t["badge_border"]}" stroke-width="1"/>'
		f'<text x="{x + w / 2:.1f}" y="{y + 14.5:.1f}" text-anchor="middle" '
		f'font-family="{FONT}" font-size="13" font-weight="600" fill="{t["badge_text"]}">{esc(text)}</text>'
	)


def svg_wrap(w, h, t, body):
	return (
		f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img">\n'
		f'<desc>Five-run medians at klaw commit {COMMIT} with 128-bit matching.</desc>\n'
		f'<rect width="{w}" height="{h}" rx="12" fill="{t["bg"]}"/>\n'
		f"{body}\n"
		f"</svg>\n"
	)


def heading(t, title, subtitle, legend):
	"""Draw a chart's title over its subtitle, and the legend's `(x, color, label)` entries on a line below."""
	parts = [
		f'<text x="24" y="33" font-family="{FONT}" font-size="21" font-weight="700" fill="{t["text"]}">{esc(title)}</text>',
		f'<text x="24" y="55" font-family="{FONT}" font-size="14" fill="{t["muted"]}">{esc(subtitle)}</text>',
	]
	for x, color, label in legend:
		parts.append(f'<rect x="{x}" y="68" width="12" height="12" rx="3" fill="{t[color]}"/>')
		parts.append(
			f'<text x="{x + 19}" y="79" font-family="{FONT}" font-size="15" font-weight="600" fill="{t["text"]}">{esc(label)}</text>'
		)
	return parts


# A panel's rows: a label and badge over one bar a checker.
CARD_W, ROW_H, BAR_H = 432, 84, 16


def panel_height(rows):
	return 40 + ROW_H * rows


def panel(t, x, y, title, rows, measure, describe):
	"""Draw a card of `rows`, each `(label, badge, [(color, median)])`, with bars as long as `measure`."""
	parts = [
		f'<rect x="{x}" y="{y}" width="{CARD_W}" height="{panel_height(len(rows))}" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>',
		f'<text x="{x + 18}" y="{y + 29}" font-family="{FONT}" font-size="17" font-weight="700" fill="{t["text"]}">{esc(title)}</text>',
	]
	top = max(m[measure] for _, _, bars in rows for _, m in bars)
	bar_x, bar_w = x + 18, 210
	for idx, (label, badge, bars) in enumerate(rows):
		gy = y + 60 + idx * ROW_H
		parts.append(
			f'<text x="{bar_x}" y="{gy}" font-family="{FONT}" font-size="13" font-weight="600" fill="{t["text"]}">{esc(label)}</text>'
		)
		parts.append(pill_right(x + CARD_W - 18, gy - 14, badge, t))
		for i, (color, m) in enumerate(bars):
			by = gy + 10 + i * (BAR_H + 5)
			width = max(3.0, bar_w * m[measure] / top)
			ink = t["muted"] if color == "other" else t["text"]
			parts.append(f'<rect x="{bar_x}" y="{by}" width="{bar_w}" height="{BAR_H}" rx="4" fill="{t["track"]}"/>')
			parts.append(f'<rect x="{bar_x}" y="{by}" width="{width:.1f}" height="{BAR_H}" rx="4" fill="{t[color]}"/>')
			parts.append(
				f'<text x="{bar_x + bar_w + 12}" y="{by + 13}" font-family="{MONO}" font-size="14" fill="{ink}">{esc(describe(m))}</text>'
			)
	return parts


def speed(m):
	return f"{fmt_sps(m['sps'])} ({m['sec']:.3g}s)"


def make_vs_tlc(compare, t):
	checks = [
		("Safety, 1 thread", "klaw-check-1", "tlc-safety-1"),
		("Safety, 8 threads", "klaw-check-8", "tlc-safety-8"),
		("Liveness (WF), 1 thread", "klaw-live-1", "tlc-live-1"),
		("Liveness (WF), 8 threads", "klaw-live-8", "tlc-live-8"),
	]
	fast, small = [], []
	for label, *tools in checks:
		klaw, tlc = (compare[("credit-streams", tool)] for tool in tools)
		bars = [("klaw", klaw), ("other", tlc)]
		fast.append((label, f"{klaw['sps'] / tlc['sps']:.0f}× TLC", bars))
		small.append((label, f"{klaw['rss'] / tlc['rss']:.1%} of TLC", bars))
	parts = heading(
		t,
		f"klaw vs. TLC 1.7.4 on SendCreditStreams ({klaw['states']:,} distinct states)",
		"Medians of five runs. TLC times exclude JVM startup.",
		[(24, "klaw", f"{KLAW} (128-bit)"), (280, "other", "TLC 1.7.4 (64-bit)")],
	)
	parts += panel(t, 20, 94, "Throughput (states / sec, higher is better)", fast, "sps", speed)
	parts += panel(t, 468, 94, "Peak memory (lower is better)", small, "rss", lambda m: fmt_bytes(m["rss"]))
	return svg_wrap(920, 94 + panel_height(len(checks)) + 20, t, "\n".join(parts))


def make_vs_stateright(compare, t):
	cases = [
		("SendCreditStreams (296k)", "credit-streams"),
		("SendCredit, 4 groups (10.97M)", "credit-four"),
		("Alternating bit (810k, heap)", "abp"),
	]
	fast, small, eight = [], [], []
	for label, case in cases:
		klaw, other = (compare[(case, f"{tool}-1")] for tool in ("klaw-check", "stateright"))
		bars = [("klaw", klaw), ("other", other)]
		fast.append((label, f"{klaw['sps'] / other['sps']:.2f}× Stateright", bars))
		small.append((label, f"{klaw['rss'] / other['rss']:.0%} of Stateright", bars))
		klaw, other = (compare[(case, f"{tool}-8")]["sec"] for tool in ("klaw-check", "stateright"))
		eight.append(f"{label.split(' (')[0]} {klaw:.3g} / {other:.3g}")
	parts = heading(
		t,
		"klaw vs. Stateright 0.31.0 on identical Rust models (safety, 1 thread)",
		"Medians of five runs with the same models and transitions.",
		[(24, "klaw", f"{KLAW} (128-bit)"), (280, "other", "Stateright (64-bit)")],
	)
	parts += panel(t, 20, 94, "Throughput (states / sec, higher is better)", fast, "sps", speed)
	parts += panel(
		t, 468, 94, "Peak memory per state (lower is better)", small, "bps", lambda m: f"{m['bps']:.0f} B ({fmt_bytes(m['rss'])})"
	)
	bottom = 94 + panel_height(len(cases))
	parts.append(
		f'<text x="24" y="{bottom + 24}" font-family="{FONT}" font-size="13" fill="{t["muted"]}">'
		f"8 threads (s), klaw / Stateright · {esc(' · '.join(eight))}</text>"
	)
	return svg_wrap(920, bottom + 40, t, "\n".join(parts))


def make_scaling(scaling, t):
	w, h = 920, 326
	runs = [scaling[(f"threads-{n}",)] for n in THREADS]
	parts = heading(
		t, "Thread scaling on SendCredit, 4 groups (10.97M states)",
		f"{KLAW} (128-bit) · Medians of five runs of the parallel search at every thread count.", [],
	)

	# Left chart area
	cx, cy, cw, ch = 20, 72, 620, 234
	parts.append(
		f'<rect x="{cx}" y="{cy}" width="{cw}" height="{ch}" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>'
	)
	px0, py0, pw, ph = cx + 72, cy + 26, 504, 154
	ticks = rate_ticks(runs)
	max_y = ticks[-1]
	xs = [thread_x(n, px0, px0 + pw) for n in THREADS]

	# Horizontal gridlines
	for val in ticks:
		y = py0 + ph - ph * (val / max_y)
		parts.append(f'<line x1="{px0}" y1="{y:.1f}" x2="{px0 + pw}" y2="{y:.1f}" stroke="{t["grid"]}" stroke-width="1"/>')
		parts.append(
			f'<text x="{px0 - 12}" y="{y + 5:.1f}" text-anchor="end" font-family="{MONO}" font-size="14" fill="{t["muted"]}">'
			f"{val // 1_000_000}M/s</text>"
		)

	# X labels
	for x, n in zip(xs, THREADS):
		parts.append(
			f'<text x="{x:.1f}" y="{py0 + ph + 22}" text-anchor="middle" font-family="{FONT}" font-size="15" font-weight="600" fill="{t["text"]}">{n}</text>'
		)
	parts.append(
		f'<text x="{px0 + pw / 2}" y="{py0 + ph + 41}" text-anchor="middle" font-family="{FONT}" font-size="14" fill="{t["muted"]}">threads</text>'
	)

	pts = [(x, py0 + ph - ph * (d["sps"] / max_y)) for x, d in zip(xs, runs)]
	area = (
		f"M {pts[0][0]:.1f},{py0 + ph:.1f} "
		+ " ".join(f"L {x:.1f},{y:.1f}" for x, y in pts)
		+ f" L {pts[-1][0]:.1f},{py0 + ph:.1f} Z"
	)
	line = " ".join(f"{x:.1f},{y:.1f}" for x, y in pts)
	parts.append(f'<path d="{area}" fill="{t["klaw"]}" fill-opacity=".13"/>')
	parts.append(
		f'<polyline points="{line}" fill="none" stroke="{t["klaw"]}" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>'
	)
	for (x, y), d in zip(pts, runs):
		parts.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="5" fill="{t["klaw"]}" stroke="{t["card"]}" stroke-width="2"/>')
		parts.append(
			f'<text x="{x:.1f}" y="{y - 14:.1f}" text-anchor="middle" font-family="{MONO}" font-size="15" font-weight="700" '
			f'paint-order="stroke" stroke="{t["card"]}" stroke-width="4" fill="{t["text"]}">'
			f"{d['sps'] / 1_000_000:.2f}M</text>"
		)

	# Right KPI cards
	kx, kw = 656, 244
	one, eight = runs[0], runs[-1]
	kpis = [
		(
			f"{eight['sps'] / 1e6:.2f}M states/s",
			"Throughput on 8 threads",
			f"10.97M states in {eight['sec']:.2f}s",
		),
		(
			f"{one['sps'] / 1e6:.2f}M states/s",
			"Throughput on 1 thread",
			f"10.97M states in {one['sec']:.2f}s",
		),
		(
			f"{eight['bps']:.1f} B / state",
			"Peak memory on 8 threads",
			"Includes the frontier and runtime",
		),
	]
	for idx, (big, title, sub) in enumerate(kpis):
		ky = 72 + idx * 81
		parts.append(
			f'<rect x="{kx}" y="{ky}" width="{kw}" height="72" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>'
		)
		parts.append(f'<rect x="{kx}" y="{ky + 12}" width="4" height="48" rx="2" fill="{t["klaw"]}"/>')
		parts.append(
			f'<text x="{kx + 16}" y="{ky + 26}" font-family="{FONT}" font-size="20" font-weight="700" fill="{t["text"]}">{esc(big)}</text>'
		)
		parts.append(
			f'<text x="{kx + 16}" y="{ky + 45}" font-family="{FONT}" font-size="14" font-weight="600" fill="{t["text"]}">{esc(title)}</text>'
		)
		parts.append(
			f'<text x="{kx + 16}" y="{ky + 62}" font-family="{FONT}" font-size="12" fill="{t["muted"]}">{esc(sub)}</text>'
		)

	return svg_wrap(w, h, t, "\n".join(parts))


CHARTS = (
	("vs-tlc", make_vs_tlc, COMPARE_CSV),
	("vs-stateright", make_vs_stateright, COMPARE_CSV),
	("scaling", make_scaling, SCALING_CSV),
)
INPUTS = (
	Path(__file__).resolve().relative_to(ROOT).as_posix(),
	f"bench/{COMPARE_CSV}",
	f"bench/{SCALING_CSV}",
)
OUTPUT_DIR = f"{OUT.relative_to(ROOT).as_posix()}/"
OUTPUTS = tuple(f"{OUTPUT_DIR}{chart}-{name}.svg" for name in THEMES for chart, _, _ in CHARTS)


def main():
	OUT.mkdir(parents=True, exist_ok=True)
	data = {
		COMPARE_CSV: medians(COMPARE_CSV, ("case", "tool")),
		SCALING_CSV: medians(SCALING_CSV, ("checker",)),
	}
	for name, theme in THEMES.items():
		for chart, render, source in CHARTS:
			(OUT / f"{chart}-{name}.svg").write_text(render(data[source], theme), encoding="utf-8")
	print(f"Wrote {len(OUTPUTS)} SVG charts to {OUT}")


if __name__ == "__main__":
	main()
