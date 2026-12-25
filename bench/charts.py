#!/usr/bin/env python3
"""Generate dark and light SVG benchmark charts from bench/*/results.csv."""

import csv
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


def load_compare():
	rows = defaultdict(list)
	with (ROOT / "bench" / "compare" / "results.csv").open(encoding="utf-8") as f:
		for r in csv.DictReader(f):
			# Preserve the recorded run IDs from before the crate rename.
			tool = r["tool"].replace("kla-", "klaw-", 1)
			rows[(r["case"], tool)].append(r)
	med = {}
	for key, rs in rows.items():
		states = int(rs[0]["states"])
		sec = statistics.median(float(r["seconds"]) for r in rs)
		rss_mb = statistics.median(int(r["peak_rss_bytes"]) for r in rs) / (1024 * 1024)
		bps = statistics.median(float(r["peak_bytes_per_state"]) for r in rs)
		med[key] = {"states": states, "sec": sec, "sps": states / sec, "rss_mb": rss_mb, "bps": bps}
	return med


def load_parallel():
	rows = defaultdict(list)
	with (ROOT / "bench" / "state-matching" / "parallel.csv").open(encoding="utf-8") as f:
		for r in csv.DictReader(f):
			if r["build"] == "after" and r["case"] == "credit-four":
				rows[(r["checker"], r["matching"])].append(r)
	med = {}
	for key, rs in rows.items():
		sec = statistics.median(float(r["seconds"]) for r in rs)
		sps = statistics.median(float(r["states_per_second"]) for r in rs)
		bps = statistics.median(float(r["peak_bytes_per_state"]) for r in rs)
		med[key] = {"sec": sec, "sps": sps, "bps": bps}
	return med


def fmt_sps(v):
	if v >= 1_000_000:
		return f"{v / 1_000_000:.2f}M/s"
	if v >= 10_000:
		return f"{v / 1_000:.0f}k/s"
	return f"{v / 1_000:.1f}k/s"


def fmt_mb(v):
	if v >= 1000:
		return f"{v:,.0f} MB"
	return f"{v:.1f} MB"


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


def make_vs_tlc(compare, t):
	w, h = 920, 356
	k_s8 = compare[("credit-streams", "klaw-check-8")]
	t_s8 = compare[("credit-streams", "tlc-safety-8")]
	k_s1 = compare[("credit-streams", "klaw-check-1")]
	t_s1 = compare[("credit-streams", "tlc-safety-1")]
	k_l1 = compare[("credit-streams", "klaw-live-1")]
	t_l1 = compare[("credit-streams", "tlc-live-1")]

	parts = [
		f'<text x="24" y="34" font-family="{FONT}" font-size="17" font-weight="700" fill="{t["text"]}">'
		f"klaw vs. TLC 1.7.4 on SendCreditStreams (296,373 distinct states)</text>",
		f'<text x="24" y="54" font-family="{FONT}" font-size="12" fill="{t["muted"]}">'
		f"Matching state counts. TLC includes JVM startup. Medians of 3 runs (Intel Core Ultra 7 270K Plus).</text>",
		# Legend
		f'<rect x="742" y="21" width="12" height="12" rx="3" fill="{t["klaw"]}"/>',
		f'<text x="760" y="31" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">klaw 0.4</text>',
		f'<rect x="822" y="21" width="12" height="12" rx="3" fill="{t["other"]}"/>',
		f'<text x="840" y="31" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["muted"]}">TLC 1.7</text>',
	]

	# Left card: Throughput (higher is better)
	lx, ly, cw, ch = 20, 72, 432, 264
	parts.append(
		f'<rect x="{lx}" y="{ly}" width="{cw}" height="{ch}" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>'
	)
	parts.append(
		f'<text x="{lx + 18}" y="{ly + 26}" font-family="{FONT}" font-size="13.5" font-weight="700" fill="{t["text"]}">'
		f"Throughput (states / sec, higher is better)</text>"
	)

	groups_left = [
		("Safety (8 threads / 8 workers)", f"{t_s8['sec'] / k_s8['sec']:.0f}x faster", k_s8, t_s8),
		("Safety (1 thread / 1 worker)", f"{t_s1['sec'] / k_s1['sec']:.0f}x faster", k_s1, t_s1),
		("Liveness WF (klaw 1T vs TLC 1w)", f"{t_l1['sec'] / k_l1['sec']:.0f}x faster", k_l1, t_l1),
	]
	max_sps = max(k_s8["sps"], k_s1["sps"], k_l1["sps"])
	bar_x = lx + 18
	bar_w = 248

	for idx, (label, badge, kv, tv) in enumerate(groups_left):
		gy = ly + 56 + idx * 70
		parts.append(
			f'<text x="{bar_x}" y="{gy}" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">{esc(label)}</text>'
		)
		parts.append(pill_right(lx + cw - 18, gy - 14, badge, t))

		# klaw bar
		kw = max(6.0, bar_w * (kv["sps"] / max_sps))
		parts.append(f'<rect x="{bar_x}" y="{gy + 8}" width="{bar_w}" height="14" rx="4" fill="{t["track"]}"/>')
		parts.append(f'<rect x="{bar_x}" y="{gy + 8}" width="{kw:.1f}" height="14" rx="4" fill="{t["klaw"]}"/>')
		parts.append(
			f'<text x="{bar_x + bar_w + 10}" y="{gy + 19}" font-family="{MONO}" font-size="11" font-weight="600" fill="{t["text"]}">'
			f"{fmt_sps(kv['sps'])} ({kv['sec']:.2f}s)</text>"
		)

		# tlc bar
		tw = max(3.0, bar_w * (tv["sps"] / max_sps))
		parts.append(f'<rect x="{bar_x}" y="{gy + 27}" width="{bar_w}" height="14" rx="4" fill="{t["track"]}"/>')
		parts.append(f'<rect x="{bar_x}" y="{gy + 27}" width="{tw:.1f}" height="14" rx="4" fill="{t["other"]}"/>')
		parts.append(
			f'<text x="{bar_x + bar_w + 10}" y="{gy + 38}" font-family="{MONO}" font-size="11" fill="{t["muted"]}">'
			f"{fmt_sps(tv['sps'])} ({tv['sec']:.1f}s)</text>"
		)

	# Right card: Peak Memory (lower is better)
	rx = 468
	parts.append(
		f'<rect x="{rx}" y="{ly}" width="{cw}" height="{ch}" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>'
	)
	parts.append(
		f'<text x="{rx + 18}" y="{ly + 26}" font-family="{FONT}" font-size="13.5" font-weight="700" fill="{t["text"]}">'
		f"Peak Memory (MB, lower is better)</text>"
	)

	groups_right = [
		("Safety (8 threads / 8 workers)", f"{t_s8['rss_mb'] / k_s8['rss_mb']:.0f}x less RAM", k_s8, t_s8),
		("Safety (1 thread / 1 worker)", f"{t_s1['rss_mb'] / k_s1['rss_mb']:.0f}x less RAM", k_s1, t_s1),
		("Liveness WF (klaw 1T vs TLC 1w)", f"{t_l1['rss_mb'] / k_l1['rss_mb']:.0f}x less RAM", k_l1, t_l1),
	]
	max_mb = max(t_s8["rss_mb"], t_s1["rss_mb"], t_l1["rss_mb"])
	rbar_x = rx + 18
	rbar_w = 248

	for idx, (label, badge, kv, tv) in enumerate(groups_right):
		gy = ly + 56 + idx * 70
		parts.append(
			f'<text x="{rbar_x}" y="{gy}" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">{esc(label)}</text>'
		)
		parts.append(pill_right(rx + cw - 18, gy - 14, badge, t))

		kw = max(3.0, rbar_w * (kv["rss_mb"] / max_mb))
		parts.append(f'<rect x="{rbar_x}" y="{gy + 8}" width="{rbar_w}" height="14" rx="4" fill="{t["track"]}"/>')
		parts.append(f'<rect x="{rbar_x}" y="{gy + 8}" width="{kw:.1f}" height="14" rx="4" fill="{t["klaw"]}"/>')
		parts.append(
			f'<text x="{rbar_x + rbar_w + 10}" y="{gy + 19}" font-family="{MONO}" font-size="11" font-weight="600" fill="{t["text"]}">'
			f"{fmt_mb(kv['rss_mb'])} ({kv['bps']:.0f} B/st)</text>"
		)

		tw = max(6.0, rbar_w * (tv["rss_mb"] / max_mb))
		parts.append(f'<rect x="{rbar_x}" y="{gy + 27}" width="{rbar_w}" height="14" rx="4" fill="{t["track"]}"/>')
		parts.append(f'<rect x="{rbar_x}" y="{gy + 27}" width="{tw:.1f}" height="14" rx="4" fill="{t["other"]}"/>')
		parts.append(
			f'<text x="{rbar_x + rbar_w + 10}" y="{gy + 38}" font-family="{MONO}" font-size="11" fill="{t["muted"]}">'
			f"{fmt_mb(tv['rss_mb'])}</text>"
		)

	return svg_wrap(w, h, t, "\n".join(parts))


def make_vs_stateright(compare, t):
	w, h = 920, 368
	cases = [
		("SendCreditStreams (296k)", "credit-streams"),
		("SendCredit 4-group (10.97M)", "credit-four"),
		("Alternating bit (810k, heap)", "abp"),
	]
	parts = [
		f'<text x="24" y="34" font-family="{FONT}" font-size="17" font-weight="700" fill="{t["text"]}">'
		f"klaw vs. Stateright 0.31.0 on identical Rust models (safety BFS)</text>",
		f'<text x="24" y="54" font-family="{FONT}" font-size="12" fill="{t["muted"]}">'
		f"Exact same Explore state machines and transitions. klaw uses 128-bit fingerprints vs. Stateright's 64-bit hashes.</text>",
		f'<rect x="706" y="21" width="12" height="12" rx="3" fill="{t["klaw"]}"/>',
		f'<text x="724" y="31" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">klaw 0.4</text>',
		f'<rect x="786" y="21" width="12" height="12" rx="3" fill="{t["other"]}"/>',
		f'<text x="804" y="31" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["muted"]}">Stateright</text>',
	]

	lx, ly, cw, ch = 20, 72, 432, 260
	rx = 468
	# Left card: Single-thread throughput
	parts.append(
		f'<rect x="{lx}" y="{ly}" width="{cw}" height="{ch}" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>'
	)
	parts.append(
		f'<text x="{lx + 18}" y="{ly + 26}" font-family="{FONT}" font-size="13.5" font-weight="700" fill="{t["text"]}">'
		f"1-Thread Throughput (states / sec, higher is better)</text>"
	)

	max_sps = max(compare[(c, "klaw-check-1")]["sps"] for _, c in cases)
	bar_x = lx + 18
	bar_w = 246
	for idx, (label, key) in enumerate(cases):
		kv = compare[(key, "klaw-check-1")]
		sv = compare[(key, "stateright-1")]
		gy = ly + 56 + idx * 68
		ratio = kv["sps"] / sv["sps"]
		parts.append(
			f'<text x="{bar_x}" y="{gy}" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">{esc(label)}</text>'
		)
		parts.append(pill_right(lx + cw - 18, gy - 14, f"{ratio:.1f}x faster", t))

		kw = max(6.0, bar_w * (kv["sps"] / max_sps))
		parts.append(f'<rect x="{bar_x}" y="{gy + 8}" width="{bar_w}" height="14" rx="4" fill="{t["track"]}"/>')
		parts.append(f'<rect x="{bar_x}" y="{gy + 8}" width="{kw:.1f}" height="14" rx="4" fill="{t["klaw"]}"/>')
		parts.append(
			f'<text x="{bar_x + bar_w + 10}" y="{gy + 19}" font-family="{MONO}" font-size="11" font-weight="600" fill="{t["text"]}">'
			f"{fmt_sps(kv['sps'])} ({kv['sec']:.2f}s)</text>"
		)

		sw = max(6.0, bar_w * (sv["sps"] / max_sps))
		parts.append(f'<rect x="{bar_x}" y="{gy + 27}" width="{bar_w}" height="14" rx="4" fill="{t["track"]}"/>')
		parts.append(f'<rect x="{bar_x}" y="{gy + 27}" width="{sw:.1f}" height="14" rx="4" fill="{t["other"]}"/>')
		parts.append(
			f'<text x="{bar_x + bar_w + 10}" y="{gy + 38}" font-family="{MONO}" font-size="11" fill="{t["muted"]}">'
			f"{fmt_sps(sv['sps'])} ({sv['sec']:.2f}s)</text>"
		)

	# Right card: Peak Memory per State (lower is better)
	parts.append(
		f'<rect x="{rx}" y="{ly}" width="{cw}" height="{ch}" rx="10" fill="{t["card"]}" stroke="{t["border"]}" stroke-width="1"/>'
	)
	parts.append(
		f'<text x="{rx + 18}" y="{ly + 26}" font-family="{FONT}" font-size="13.5" font-weight="700" fill="{t["text"]}">'
		f"Peak Memory per State (bytes, lower is better)</text>"
	)

	max_bps = max(compare[(c, "stateright-1")]["bps"] for _, c in cases)
	rbar_x = rx + 18
	rbar_w = 246
	for idx, (label, key) in enumerate(cases):
		kv = compare[(key, "klaw-check-1")]
		sv = compare[(key, "stateright-1")]
		gy = ly + 56 + idx * 68
		ratio = sv["bps"] / kv["bps"]
		parts.append(
			f'<text x="{rbar_x}" y="{gy}" font-family="{FONT}" font-size="12" font-weight="600" fill="{t["text"]}">{esc(label)}</text>'
		)
		parts.append(pill_right(rx + cw - 18, gy - 14, f"{ratio:.1f}x less RAM", t))

		kw = max(6.0, rbar_w * (kv["bps"] / max_bps))
		parts.append(f'<rect x="{rbar_x}" y="{gy + 8}" width="{rbar_w}" height="14" rx="4" fill="{t["track"]}"/>')
		parts.append(f'<rect x="{rbar_x}" y="{gy + 8}" width="{kw:.1f}" height="14" rx="4" fill="{t["klaw"]}"/>')
		parts.append(
			f'<text x="{rbar_x + rbar_w + 10}" y="{gy + 19}" font-family="{MONO}" font-size="11" font-weight="600" fill="{t["text"]}">'
			f"{kv['bps']:.0f} B ({fmt_mb(kv['rss_mb'])})</text>"
		)

		sw = max(6.0, rbar_w * (sv["bps"] / max_bps))
		parts.append(f'<rect x="{rbar_x}" y="{gy + 27}" width="{rbar_w}" height="14" rx="4" fill="{t["track"]}"/>')
		parts.append(f'<rect x="{rbar_x}" y="{gy + 27}" width="{sw:.1f}" height="14" rx="4" fill="{t["other"]}"/>')
		parts.append(
			f'<text x="{rbar_x + rbar_w + 10}" y="{gy + 38}" font-family="{MONO}" font-size="11" fill="{t["muted"]}">'
			f"{sv['bps']:.0f} B ({fmt_mb(sv['rss_mb'])})</text>"
		)

	parts.append(
		f'<text x="24" y="352" font-family="{FONT}" font-size="11.5" fill="{t["muted"]}">'
		f"8 threads: klaw wins on heap-backed ABP (0.37s vs 0.48s), ties on SendCreditStreams (0.058s vs 0.060s), trails on 10.97M inline states (3.13s vs 2.44s).</text>"
	)
	return svg_wrap(w, h, t, "\n".join(parts))


def make_scaling(parallel, t):
	w, h = 920, 326
	threads = [1, 2, 4, 8]
	s128 = [parallel[(f"threads-{n}", "128")] for n in threads]
	sexact = [parallel[(f"threads-{n}", "exact")] for n in threads]

	parts = [
		f'<text x="24" y="34" font-family="{FONT}" font-size="17" font-weight="700" fill="{t["text"]}">'
		f"Multi-core Scaling on 10.97M States (SendCreditStreams, 4 groups)</text>",
		f'<text x="24" y="54" font-family="{FONT}" font-size="12" fill="{t["muted"]}">'
		f"Level-synchronous BFS over a 1,024-shard visited set (medians of 3 runs; bench/state-matching/parallel.csv).</text>",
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
	max_y = 6_000_000.0
	xs = [px0 + 28 + (pw - 56) * (i / 3) for i in range(4)]

	# Horizontal gridlines
	for tick in range(0, 7):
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

	def plot_series(data, color, fill, label_dy):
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
				f'<text x="{x:.1f}" y="{y + label_dy:.1f}" text-anchor="middle" font-family="{MONO}" font-size="10.5" font-weight="700" fill="{t["text"]}">'
				f"{d['sps'] / 1_000_000:.2f}M</text>"
			)

	plot_series(sexact, t["exact"], t["exact_fill"], 18)
	plot_series(s128, t["klaw"], t["klaw_fill"], -11)

	# Right KPI cards
	kx, kw = 656, 244
	kpis = [
		(
			f"{s128[-1]['sps'] / 1e6:.2f}M states/s",
			"8-thread throughput",
			f"10.97M states in {s128[-1]['sec']:.2f}s ({s128[0]['sec'] / s128[-1]['sec']:.1f}x)",
			t["klaw"],
		),
		(
			f"{s128[-1]['bps']:.1f} B / state",
			"128-bit peak RSS at 8T",
			"Includes the frontier and runtime",
			t["klaw_soft"],
		),
		(
			f"{sexact[0]['sec'] / sexact[-1]['sec']:.1f}x speedup",
			"Exact Eq mode on 8T",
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
	compare = load_compare()
	parallel = load_parallel()
	for name, theme in THEMES.items():
		(OUT / f"vs-tlc-{name}.svg").write_text(make_vs_tlc(compare, theme), encoding="utf-8")
		(OUT / f"vs-stateright-{name}.svg").write_text(make_vs_stateright(compare, theme), encoding="utf-8")
		(OUT / f"scaling-{name}.svg").write_text(make_scaling(parallel, theme), encoding="utf-8")
	print(f"Wrote 6 SVG charts to {OUT}")


if __name__ == "__main__":
	main()
