#!/usr/bin/env python3
"""Generate dark and light SVG benchmark charts from the recorded runs under bench/."""

import csv
import math
from pathlib import Path
import statistics
from collections import defaultdict

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "assets" / "charts"

THEMES = {
	"dark": {
		"bg": "#0d1117",
		"card": "#161b22",
		"border": "#30363d",
		"text": "#f0f6fc",
		"muted": "#8b949e",
		"grid": "#21262d",
		"track": "#21262d",
		"klaw": "#f97316",
		"klaw_soft": "#fb923c",
		"klaw_fill": "rgba(249, 115, 22, 0.16)",
		"exact": "#38bdf8",
		"exact_fill": "rgba(56, 189, 248, 0.14)",
		"other": "#6e7681",
		"other_hi": "#8b949e",
		"badge_bg": "#2b1a10",
		"badge_border": "#7c2d12",
		"badge_text": "#fdba74",
	},
	"light": {
		"bg": "#ffffff",
		"card": "#f6f8fa",
		"border": "#d0d7de",
		"text": "#1f2328",
		"muted": "#59636e",
		"grid": "#e6ebf1",
		"track": "#eaeef2",
		"klaw": "#ea580c",
		"klaw_soft": "#f97316",
		"klaw_fill": "rgba(234, 88, 12, 0.13)",
		"exact": "#0284c7",
		"exact_fill": "rgba(2, 132, 199, 0.12)",
		"other": "#8c959f",
		"other_hi": "#6e7781",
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
	"""Return the median of each measure over the runs sharing the columns `key` names."""
	rows = defaultdict(list)
	with (ROOT / "bench" / path).open(encoding="utf-8") as f:
		for r in csv.DictReader(f):
			rows[tuple(r[k] for k in key)].append(r)

	def median(rs, column):
		return statistics.median(float(r[column]) for r in rs)

	med = {}
	for k, rs in rows.items():
		sec = median(rs, "search_seconds" if "search_seconds" in rs[0] else "seconds")
		rss = median(rs, "peak_rss_bytes")
		states = int(rs[0]["states"])
		med[k] = {"states": states, "sec": sec, "sps": states / sec, "rss": rss, "bps": rss / states}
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


def versus(ratio, more, less):
	"""Say how many times better a ratio is, or worse, or that it is neither."""
	if 0.95 < ratio < 1.05:
		return "about even"
	return f"{fmt_times(ratio)} {more}" if ratio > 1 else f"{fmt_times(1 / ratio)} {less}"


def fmt_times(ratio):
	return f"{ratio:.0f}x" if ratio >= 10 else f"{ratio:.1f}x"


def pill_right(right_x, y, text, t):
	w = max(62, int(len(text) * 7.2) + 18)
	x = right_x - w
	return (
		f'<rect x="{x}" y="{y}" width="{w}" height="20" rx="10" '
		f'fill="{t["badge_bg"]}" stroke="{t["badge_border"]}" stroke-width="1"/>'
		f'<text x="{x + w / 2:.1f}" y="{y + 13.5:.1f}" text-anchor="middle" '
		f'font-family="{FONT}" font-size="11" font-weight="600" fill="{t["badge_text"]}">{esc(text)}</text>'
	)


def svg_wrap(w, h, t, body):
	return (
		f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img">\n'
		f'<rect width="{w}" height="{h}" rx="12" fill="{t["bg"]}"/>\n'
		f"{body}\n"
		f"</svg>\n"
	)


def heading(t, title, subtitle, legend):
	"""Draw a chart's title over its subtitle, and the legend's `(x, color, label)` entries on a line below."""
	parts = [
		f'<text x="24" y="34" font-family="{FONT}" font-size="17" font-weight="700" fill="{t["text"]}">{esc(title)}</text>',
		f'<text x="24" y="54" font-family="{FONT}" font-size="12" fill="{t["muted"]}">{esc(subtitle)}</text>',
	]
	for x, color, label in legend:
		parts.append(f'<rect x="{x}" y="68" width="12" height="12" rx="3" fill="{t[color]}"/>')
		parts.append(
			f'<text x="{x + 18}" y="78" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">{esc(label)}</text>'
		)
	return parts


# A panel's rows: a label and badge over one bar a checker.
CARD_W, ROW_H, BAR_H = 432, 90, 13


def panel_height(rows):
	return 40 + ROW_H * rows


def panel(t, x, y, title, rows, measure, describe):
	"""Draw a card of `rows`, each `(label, badge, [(color, median)])`, with bars as long as `measure`."""
	parts = [
		f'<rect x="{x}" y="{y}" width="{CARD_W}" height="{panel_height(len(rows))}" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>',
		f'<text x="{x + 18}" y="{y + 26}" font-family="{FONT}" font-size="13.5" font-weight="700" fill="{t["text"]}">{esc(title)}</text>',
	]
	top = max(m[measure] for _, _, bars in rows for _, m in bars)
	bar_x, bar_w = x + 18, 240
	for idx, (label, badge, bars) in enumerate(rows):
		gy = y + 56 + idx * ROW_H
		parts.append(
			f'<text x="{bar_x}" y="{gy}" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">{esc(label)}</text>'
		)
		parts.append(pill_right(x + CARD_W - 18, gy - 14, badge, t))
		for i, (color, m) in enumerate(bars):
			by = gy + 10 + i * (BAR_H + 5)
			width = max(3.0, bar_w * m[measure] / top)
			ink = t["muted"] if color == "other" else t["text"]
			parts.append(f'<rect x="{bar_x}" y="{by}" width="{bar_w}" height="{BAR_H}" rx="4" fill="{t["track"]}"/>')
			parts.append(f'<rect x="{bar_x}" y="{by}" width="{width:.1f}" height="{BAR_H}" rx="4" fill="{t[color]}"/>')
			parts.append(
				f'<text x="{bar_x + bar_w + 10}" y="{by + 10.5}" font-family="{MONO}" font-size="11" fill="{ink}">{esc(describe(m))}</text>'
			)
	return parts


def speed(m):
	return f"{fmt_sps(m['sps'])} ({m['sec']:.3g}s)"


def make_vs_tlc(compare, t):
	checks = [
		("Safety, 1 thread", "klaw-exact-1", "klaw-check-1", "tlc-safety-1"),
		("Safety, 8 threads", "klaw-exact-8", "klaw-check-8", "tlc-safety-8"),
		("Liveness (WF), 1 thread", "klaw-exact-live-1", "klaw-live-1", "tlc-live-1"),
		("Liveness (WF), 8 threads", "klaw-exact-live-8", "klaw-live-8", "tlc-live-8"),
	]
	fast, small = [], []
	for label, *tools in checks:
		exact, digest, tlc = (compare[("credit-streams", tool)] for tool in tools)
		bars = [("exact", exact), ("klaw", digest), ("other", tlc)]
		fast.append((label, f"exact {versus(tlc['sec'] / exact['sec'], 'faster', 'slower')}", bars))
		small.append((label, f"exact {versus(tlc['rss'] / exact['rss'], 'less RAM', 'more RAM')}", bars))
	parts = heading(
		t,
		f"klaw vs. TLC 1.7.4 on SendCreditStreams ({exact['states']:,} distinct states)",
		"Matching rules and state counts. Search time only: TLC's own reported time, without JVM startup. Medians of 3 runs.",
		[(24, "exact", "klaw 0.7 (exact Eq, default)"), (222, "klaw", "klaw 0.7 (128-bit)"), (366, "other", "TLC 1.7.4 (64-bit)")],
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
		exact, digest, other = (compare[(case, f"{tool}-1")] for tool in ("klaw-exact", "klaw-check", "stateright"))
		bars = [("exact", exact), ("klaw", digest), ("other", other)]
		fast.append((label, f"128-bit {versus(other['sec'] / digest['sec'], 'faster', 'slower')}", bars))
		small.append((label, f"128-bit {versus(other['rss'] / digest['rss'], 'less RAM', 'more RAM')}", bars))
		exact, digest, other = (compare[(case, f"{tool}-8")]["sec"] for tool in ("klaw-exact", "klaw-check", "stateright"))
		eight.append(f"{label.split(' (')[0]} {exact:.3g} / {digest:.3g} / {other:.3g}")
	parts = heading(
		t,
		"klaw vs. Stateright 0.31.0 on identical Rust models (safety, 1 thread)",
		"The same machines and transitions. Medians of 3 runs.",
		[
			(24, "exact", "klaw 0.7 (exact Eq, default)"),
			(222, "klaw", "klaw 0.7 (128-bit)"),
			(366, "other", "Stateright (64-bit)"),
		],
	)
	parts += panel(t, 20, 94, "Throughput (states / sec, higher is better)", fast, "sps", speed)
	parts += panel(
		t, 468, 94, "Peak memory per state (lower is better)", small, "bps", lambda m: f"{m['bps']:.0f} B ({fmt_bytes(m['rss'])})"
	)
	bottom = 94 + panel_height(len(cases))
	parts.append(
		f'<text x="24" y="{bottom + 24}" font-family="{FONT}" font-size="11.5" fill="{t["muted"]}">'
		f"Seconds on 8 threads, exact / 128-bit / Stateright: {esc('; '.join(eight))}.</text>"
	)
	return svg_wrap(920, bottom + 40, t, "\n".join(parts))


def make_scaling(scaling, t):
	w, h = 920, 326
	threads = [1, 2, 4, 8]
	s128 = [scaling[(f"threads-{n}", "128")] for n in threads]
	sexact = [scaling[(f"threads-{n}", "exact")] for n in threads]

	parts = [
		f'<text x="24" y="34" font-family="{FONT}" font-size="17" font-weight="700" fill="{t["text"]}">'
		f"klaw 0.7 multi-core scaling on SendCredit, 4 groups (10.97M states)</text>",
		f'<text x="24" y="54" font-family="{FONT}" font-size="12" fill="{t["muted"]}">'
		f"Level-synchronous BFS that looks states up in batches of 64. Speedups are over threads(1), the same search on one thread. Medians of 3 runs.</text>",
		f'<circle cx="672" cy="27" r="5" fill="{t["klaw"]}"/>',
		f'<text x="684" y="31" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">128-bit</text>',
		f'<circle cx="804" cy="27" r="5" fill="{t["exact"]}"/>',
		f'<text x="816" y="31" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">Exact (Eq)</text>',
	]

	# Left chart area
	cx, cy, cw, ch = 20, 72, 620, 234
	parts.append(
		f'<rect x="{cx}" y="{cy}" width="{cw}" height="{ch}" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>'
	)
	px0, py0, pw, ph = cx + 62, cy + 28, 530, 162
	ticks = math.ceil(max(d["sps"] for d in s128 + sexact) / 1e6 * 1.1)
	max_y = ticks * 1e6
	xs = [px0 + 28 + (pw - 56) * (i / 3) for i in range(4)]

	# Horizontal gridlines
	for tick in range(ticks + 1):
		val = tick * 1_000_000
		y = py0 + ph - ph * (val / max_y)
		parts.append(f'<line x1="{px0}" y1="{y:.1f}" x2="{px0 + pw}" y2="{y:.1f}" stroke="{t["grid"]}" stroke-width="1"/>')
		parts.append(
			f'<text x="{px0 - 10}" y="{y + 4:.1f}" text-anchor="end" font-family="{MONO}" font-size="10.5" fill="{t["muted"]}">'
			f"{tick}M/s</text>"
		)

	# X labels
	for x, n in zip(xs, threads):
		label = "1 thread" if n == 1 else f"{n} threads"
		parts.append(
			f'<text x="{x:.1f}" y="{py0 + ph + 24}" text-anchor="middle" font-family="{FONT}" font-size="11.5" font-weight="600" fill="{t["muted"]}">'
			f"{label}</text>"
		)

	def plot_series(data, color, fill, label_dx, label_dy):
		pts = [(x, py0 + ph - ph * (d["sps"] / max_y)) for x, d in zip(xs, data)]
		area = (
			f"M {pts[0][0]:.1f},{py0 + ph:.1f} "
			+ " ".join(f"L {x:.1f},{y:.1f}" for x, y in pts)
			+ f" L {pts[-1][0]:.1f},{py0 + ph:.1f} Z"
		)
		line = " ".join(f"{x:.1f},{y:.1f}" for x, y in pts)
		parts.append(f'<path d="{area}" fill="{fill}"/>')
		parts.append(
			f'<polyline points="{line}" fill="none" stroke="{color}" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>'
		)
		for (x, y), d in zip(pts, data):
			parts.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="5" fill="{color}" stroke="{t["card"]}" stroke-width="2"/>')
			parts.append(
				f'<text x="{x + label_dx:.1f}" y="{y + label_dy:.1f}" text-anchor="middle" font-family="{MONO}" font-size="10.5" font-weight="700" fill="{t["text"]}">'
				f"{d['sps'] / 1_000_000:.2f}M</text>"
			)

	plot_series(sexact, t["exact"], t["exact_fill"], 27, 13)
	plot_series(s128, t["klaw"], t["klaw_fill"], 0, -11)

	# Right KPI cards
	kx, kw = 656, 244
	kpis = [
		(
			f"{s128[-1]['sps'] / 1e6:.2f}M states/s",
			"128-bit throughput on 8 threads",
			f"10.97M states in {s128[-1]['sec']:.2f}s ({s128[0]['sec'] / s128[-1]['sec']:.1f}x)",
			t["klaw"],
		),
		(
			f"{s128[-1]['bps']:.1f} B / state",
			"128-bit peak memory on 8 threads",
			"Includes the frontier and runtime",
			t["klaw_soft"],
		),
		(
			f"{sexact[0]['sec'] / sexact[-1]['sec']:.1f}x speedup",
			"Exact Eq (default) on 8 threads",
			f"{sexact[-1]['sps'] / 1e6:.2f}M states/s in {sexact[-1]['sec']:.2f}s ({sexact[-1]['bps']:.0f} B/st)",
			t["exact"],
		),
	]
	for idx, (big, title, sub, accent) in enumerate(kpis):
		ky = 72 + idx * 81
		parts.append(
			f'<rect x="{kx}" y="{ky}" width="{kw}" height="72" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>'
		)
		parts.append(f'<rect x="{kx}" y="{ky + 12}" width="4" height="48" rx="2" fill="{accent}"/>')
		parts.append(
			f'<text x="{kx + 16}" y="{ky + 29}" font-family="{FONT}" font-size="18" font-weight="800" fill="{t["text"]}">{esc(big)}</text>'
		)
		parts.append(
			f'<text x="{kx + 16}" y="{ky + 46}" font-family="{FONT}" font-size="11.5" font-weight="600" fill="{t["text"]}">{esc(title)}</text>'
		)
		parts.append(
			f'<text x="{kx + 16}" y="{ky + 61}" font-family="{FONT}" font-size="10.5" fill="{t["muted"]}">{esc(sub)}</text>'
		)

	return svg_wrap(w, h, t, "\n".join(parts))


def main():
	OUT.mkdir(parents=True, exist_ok=True)
	compare = medians("compare/results.csv", ("case", "tool"))
	scaling = medians("state-matching/scaling.csv", ("checker", "matching"))
	for name, theme in THEMES.items():
		(OUT / f"vs-tlc-{name}.svg").write_text(make_vs_tlc(compare, theme), encoding="utf-8")
		(OUT / f"vs-stateright-{name}.svg").write_text(make_vs_stateright(compare, theme), encoding="utf-8")
		(OUT / f"scaling-{name}.svg").write_text(make_scaling(scaling, theme), encoding="utf-8")
	print(f"Wrote 6 SVG charts to {OUT}")


if __name__ == "__main__":
	main()
