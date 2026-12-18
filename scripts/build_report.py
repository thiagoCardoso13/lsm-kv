#!/usr/bin/env python3
"""Builds docs/index.html from the result files. Standard library only.

Inputs: docs/campaign.csv, docs/bench.csv, docs/mutations.csv and docs/evidence.txt
(see the Makefile: `make campaign bench mutations evidence`).
"""
import csv
import html
import pathlib
import re

DOCS = pathlib.Path(__file__).resolve().parent.parent / "docs"
REPO = "https://github.com/thiagoCardoso13/lsm-kv"


def rows(name):
    with open(DOCS / name, newline="") as f:
        return list(csv.DictReader(f))


BENCH = rows("bench.csv")


def val(experiment, setting, metric):
    for r in BENCH:
        if r["experiment"] == experiment and r["setting"] == setting and r["metric"] == metric:
            return float(r["value"])
    raise KeyError((experiment, setting, metric))


def settings(experiment):
    seen = []
    for r in BENCH:
        if r["experiment"] == experiment and r["setting"] not in seen:
            seen.append(r["setting"])
    return seen


def table(head, body):
    cells = "".join(f"<th>{html.escape(h)}</th>" for h in head)
    lines = "".join("<tr>" + "".join(f"<td>{c}</td>" for c in row) + "</tr>" for row in body)
    return f'<div class="scroll"><table><tr>{cells}</tr>{lines}</table></div>'


def n(x, digits=0):
    return f"{x:,.{digits}f}"


def bars(items, unit, digits=1):
    """Horizontal bars. items: list of (label, value)."""
    top = max(v for _, v in items) or 1
    row_h, left, width = 30, 190, 700
    h = row_h * len(items) + 8
    out = [f'<svg viewBox="0 0 {left + width + 90} {h}" role="img" aria-label="{html.escape(unit)}">']
    for i, (label, v) in enumerate(items):
        y = i * row_h + 4
        w = max(2, (v / top) * width)
        out.append(f'<text x="{left - 8}" y="{y + 17}" text-anchor="end">{html.escape(label)}</text>')
        out.append(f'<rect x="{left}" y="{y + 3}" width="{w:.1f}" height="20" rx="2"/>')
        out.append(f'<text x="{left + w + 6:.1f}" y="{y + 17}">{n(v, digits)}</text>')
    out.append("</svg>")
    return "".join(out)


def evidence():
    text = (DOCS / "evidence.txt").read_text()
    crashes = re.search(r"(\d+) crashes over (\d+) distinct points", text)
    flips = re.search(r"(\d+) flipped bytes, (\d+) refused, (\d+) harmless", text)
    passed = sum(int(m) for m in re.findall(r"test result: ok\. (\d+) passed", text))
    return {
        "crashes": int(crashes.group(1)),
        "points": int(crashes.group(2)),
        "flips": int(flips.group(1)),
        "refused": int(flips.group(2)),
        "harmless": int(flips.group(3)),
        "tests": passed,
    }


def main():
    ev = evidence()
    camp = rows("campaign.csv")[0]
    muts = rows("mutations.csv")
    caught = sum(m["caught"] == "yes" for m in muts)

    bloom_rows = []
    for s in settings("bloom"):
        bloom_rows.append([
            html.escape(s),
            n(val("bloom", s, "absent keys: lookups per second")),
            n(val("bloom", s, "absent keys: blocks read per lookup"), 2),
            n(val("bloom", s, "present keys: lookups per second")),
            n(val("bloom", s, "present keys: blocks read per lookup"), 2),
        ])
    wa = settings("amplification")
    amp_rows = [
        [
            html.escape(s),
            n(val("amplification", s, "write amplification"), 1) + "x",
            n(val("amplification", s, "writes per second")),
            n(val("amplification", s, "compactions")),
            n(val("amplification", s, "tables at the end")),
            n(val("amplification", s, "tables on level 0 at the end")),
        ]
        for s in wa
    ]
    w = lambda s: val("amplification", s, "write amplification")
    a2 = w("L0 trigger 2 / level 1 2 MB / growth x10")
    a4 = w("L0 trigger 4 / level 1 2 MB / growth x10")
    a8 = w("L0 trigger 8 / level 1 2 MB / growth x10")
    b2, b8 = a4, w("L0 trigger 4 / level 1 8 MB / growth x10")
    g2 = w("L0 trigger 4 / level 1 2 MB / growth x2")
    g4 = w("L0 trigger 4 / level 1 2 MB / growth x4")
    g10 = a4
    sync_off = val("durability", "log not synced", "writes per second")
    sync_on = val("durability", "every write synced", "writes per second")
    off_absent = val("bloom", "off", "absent keys: blocks read per lookup")
    on_absent = val("bloom", "10 bits per key", "absent keys: blocks read per lookup")
    off_rate = val("bloom", "off", "absent keys: lookups per second")
    on_rate = val("bloom", "10 bits per key", "absent keys: lookups per second")

    harmless = f", {n(ev['harmless'])} harmless (the byte did not matter)" if ev["harmless"] else ""
    mut_rows = [[html.escape(m["mutation"]), "yes" if m["caught"] == "yes" else '<b class="fail">no</b>', html.escape(m["caught_by"])] for m in muts]
    lat = lambda m: val("latency", "random reads", m)
    wlat = lambda m: val("latency", "random writes", m)

    page = f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>lsm-kv: test and benchmark report</title>
<style>
:root {{ color-scheme: light dark; --fg:#1b1f24; --bg:#fff; --mute:#66707a; --line:#d8dde3; --a:#1f6feb; --b:#d9480f; }}
@media (prefers-color-scheme: dark) {{ :root {{ --fg:#e6edf3; --bg:#0d1117; --mute:#8b949e; --line:#30363d; --a:#58a6ff; --b:#ff8c42; }} }}
body {{ font: 16px/1.55 system-ui, sans-serif; color: var(--fg); background: var(--bg); max-width: 820px; margin: 0 auto; padding: 24px; }}
a {{ color: var(--a); }} h1 {{ line-height: 1.2; }} h2 {{ margin-top: 2em; }}
.scroll {{ overflow-x: auto; }} table {{ border-collapse: collapse; width: 100%; font-size: 14px; }}
th, td {{ text-align: left; padding: 6px 10px; border-bottom: 1px solid var(--line); }}
td {{ font-variant-numeric: tabular-nums; }}
.fail {{ color: var(--b); }}
svg {{ width: 100%; height: auto; }} svg text {{ fill: var(--mute); font-size: 13px; }} svg rect {{ fill: var(--a); }}
.note {{ color: var(--mute); font-size: 14px; }}
.flow {{ font-family: ui-monospace, Menlo, monospace; font-size: 13px; background: color-mix(in srgb, var(--line) 35%, transparent); padding: 12px 14px; border-radius: 6px; overflow-x: auto; white-space: pre; }}
</style></head><body>
<h1>lsm-kv: a key-value store built on a log-structured merge tree</h1>
<p>Rust, standard library only. Writes go to a log and to memory, then to sorted files that are merged
level by level. A study project: it is not a database to trust with data.
<a href="{REPO}">Source code</a></p>

<div class="flow">put/delete ─► write-ahead log (checksummed, one record per batch)
              └─► memtable (sorted, in memory)
                    │ full
                    ▼
               level 0: new sorted tables (may overlap)
                    │ 4 tables
                    ▼
               level 1, 2, ...: tables that do not overlap, each level 10x larger
get ─► memtable ─► level 0, newest first ─► one table per deeper level (bloom filter first)</div>

<h2>How it is tested</h2>
<p>{ev["tests"]} tests, run on Linux and macOS in CI. Four kinds matter most.</p>
<ul>
<li><b>Random workloads against a plain map.</b> {int(camp["seeds"]):,} seeded runs of {int(camp["steps_per_seed"])} operations
(seeds starting at {int(camp["first_seed"]):,}, not used while writing the code): puts, deletes, atomic batches, flushes,
compactions, reopens and crashes, checked against a <code>BTreeMap</code> with
{int(camp["full_checks"]):,} full comparisons. <b>{int(camp["seeds_failed"])} runs disagreed.</b>
It crashed the store {int(camp["crashes"]):,} times and reopened it {int(camp["reopens"]):,} times.</li>
<li><b>A crash at every failpoint.</b> {ev["crashes"]} crashes of a fixed workload, one per failpoint hit, over
{ev["points"]} distinct points in the log, flush, manifest and compaction code, with the log append torn at four
different places. After each one the store must hold exactly the state before the interrupted write or exactly the
state after it, and keep working.</li>
<li><b>A flipped byte at every position</b> of every table and of the manifest: {n(ev["flips"])} flips,
{n(ev["refused"])} refused with a checksum error{harmless}, none returned wrong data.</li>
<li><b>Deliberately broken code.</b> {len(muts)} plausible mistakes were put into the engine one at a time;
the tests caught {caught} of them.</li>
</ul>
{table(["Mistake put into the code", "Caught", "By"], mut_rows)}
<p class="note">The first run of this check missed one: deleting the old log just before the manifest names the new
table. No failpoint sat between writing the new manifest and renaming it, so no test could crash there. The
failpoint <code>manifest_tmp_written</code> was added and the mutation is now caught.</p>

<h2>What a bloom filter buys</h2>
<p>200,000 keys written in scrambled order, then 100,000 lookups of keys that are not there and of keys that are.</p>
{table(["Bloom filter", "Absent: lookups/s", "Absent: blocks read per lookup", "Present: lookups/s", "Present: blocks read per lookup"], bloom_rows)}
<p>With 10 bits per key a lookup of a missing key reads {on_absent:.2f} blocks instead of {off_absent:.2f}
and runs {on_rate / off_rate:.1f} times as fast.</p>

<h2>Write amplification</h2>
<p>400,000 random writes of 100-byte values over 150,000 keys. Write amplification is the bytes written to disk
(log, flushes and compactions) for each byte the caller wrote.</p>
{bars([(s.replace("L0 trigger ", "L0 ").replace(" / level 1 ", " · L1 ").replace(" / growth ", " · "), val("amplification", s, "write amplification")) for s in wa], "write amplification", 1)}
{table(["Setting", "Write amplification", "Writes/s", "Compactions", "Tables at the end", "On level 0"], amp_rows)}
<p>The setting that matters most here is how early level 0 is compacted: a trigger of 2 gives
{a2:.1f}x, 4 gives {a4:.1f}x and 8 gives {a8:.1f}x, because every compaction rewrites the next level's overlapping
tables. A larger level 1 helps too ({b2:.1f}x with 2 MB, {b8:.1f}x with 8 MB). The growth factor has no clear effect at
this data size (about 18 MB, two or three levels in use): {g2:.1f}x, {g4:.1f}x and {g10:.1f}x for 2, 4 and 10.</p>

<h2>Other measurements</h2>
{table(["Measurement", "Result"], [
    ["Writes per second, log not synced", n(sync_off)],
    ["Writes per second, every write synced to disk", n(sync_on)],
    ["Sequential writes, 300,000 keys: writes/s (write amplification)", f'{n(val("writes", "sequential keys", "writes per second"))} ({val("writes", "sequential keys", "write amplification"):.1f}x)'],
    ["Random writes, 300,000 keys: writes/s (write amplification)", f'{n(val("writes", "random keys", "writes per second"))} ({val("writes", "random keys", "write amplification"):.1f}x)'],
    ["Full scan, entries per second (sequential / random store)", f'{n(val("scan", "sequential keys", "entries per second"))} / {n(val("scan", "random keys", "entries per second"))}'],
    ["Random write latency: median / 99th / 99.9th percentile", f'{wlat("median microseconds"):.1f} / {wlat("99th percentile microseconds"):.1f} / {wlat("99.9th percentile microseconds"):.1f} µs'],
    ["Slowest single write (a flush and compactions ran inside it)", f'{wlat("slowest microseconds") / 1000:.0f} ms'],
    ["Random read latency, median", f'{lat("median microseconds"):.1f} µs'],
    ["Random read latency, 99th percentile", f'{lat("99th percentile microseconds"):.1f} µs'],
    ["Random read latency, 99.9th percentile", f'{lat("99.9th percentile microseconds"):.1f} µs'],
])}
<p class="note">Measured on one laptop (Apple M5, macOS, internal SSD) with the store in a temporary directory. The
operating system caches files, so reads are faster than a cold disk would allow. On macOS the standard library
syncs with <code>F_FULLFSYNC</code>, which waits for the disk itself and is slower than <code>fsync</code> on Linux.
Compare numbers inside one table, not with other databases.</p>

<h2>Limits</h2>
<ul>
<li>One process, one writer, no locking between processes and no background threads: flushes and compactions run
inside the write that triggers them, so that one write is slow (the slowest took tens of milliseconds).</li>
<li>Crashes are simulated by failing at named points. Power loss, which can drop data the operating system had
not yet written, is not simulated; durability on real hardware rests on the sync calls being in the right places.</li>
<li>The recovery rule for the log is "stop at the first bad record", so damage in the middle of the log also loses
what follows it. It never invents data.</li>
<li>No compression, no prefix compression of keys, no block cache, no snapshots across reopen, Unix only.</li>
<li>Reads and the tests were written by the same person, so they share assumptions.</li>
</ul>
</body></html>
"""
    (DOCS / "index.html").write_text(page)
    print("wrote docs/index.html")


if __name__ == "__main__":
    main()
