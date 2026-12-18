#!/usr/bin/env python3
"""Records docs/demo.gif: a real session with the `lsm` shell, drawn as a terminal.

The session is run for real (cargo build --release first); only the drawing is synthetic.
Needs Pillow, which is not a runtime dependency. Uses a macOS font when present.
"""
import pathlib
import shutil
import subprocess
import tempfile

from PIL import Image, ImageDraw, ImageFont

ROOT = pathlib.Path(__file__).resolve().parent.parent
W, H = 1000, 560
BG, BAR, FG, GREY, GREEN, ORANGE, BLUE = "#0d1117", "#161b22", "#e6edf3", "#8b949e", "#3fb950", "#ff8c42", "#58a6ff"
SESSION = """put city Elche
get city
del city
get city
fill 60000
stats
scan user:0000100 user:0000110
compact
stats
get user:0000102
quit
"""


def font(size):
    path = "/System/Library/Fonts/Menlo.ttc"
    if pathlib.Path(path).exists():
        return ImageFont.truetype(path, size)
    return ImageFont.load_default(size)


def run_session():
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="lsm-demo-"))
    try:
        out = subprocess.run(
            [str(ROOT / "target/release/lsm"), "--echo", str(tmp / "db")],
            input=SESSION, capture_output=True, text=True, check=True,
        ).stdout
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    # Group the output by command.
    steps = []
    for line in out.splitlines():
        if line.startswith("lsm> "):
            steps.append((line[5:], []))
        elif steps:
            steps[-1][1].append(line)
    return [s for s in steps if s[0] != "quit"]


def colour(line):
    if line in ("ok",):
        return GREEN
    if line.startswith("(not found)"):
        return ORANGE
    if line.startswith("write amplification") or line.startswith("level"):
        return BLUE
    return GREY


def main():
    steps = run_session()
    f = font(17)
    line_h = 24
    rows_visible = (H - 70) // line_h
    frames, durations = [], []

    def draw(lines, typing=None):
        img = Image.new("RGB", (W, H), BG)
        d = ImageDraw.Draw(img)
        d.rectangle([0, 0, W, 40], fill=BAR)
        for i, c in enumerate(("#ff5f56", "#ffbd2e", "#27c93f")):
            d.ellipse([16 + i * 22, 14, 28 + i * 22, 26], fill=c)
        d.text((W // 2, 20), "lsm-kv shell", fill=GREY, font=f, anchor="mm")
        shown = lines[-(rows_visible - (1 if typing is not None else 0)):] if typing is not None else lines[-rows_visible:]
        y = 56
        for kind, text in shown:
            if kind == "cmd":
                d.text((24, y), "lsm> ", fill=GREEN, font=f)
                d.text((24 + f.getlength("lsm> "), y), text, fill=FG, font=f)
            else:
                d.text((24, y), text[:100], fill=colour(text), font=f)
            y += line_h
        if typing is not None:
            d.text((24, y), "lsm> ", fill=GREEN, font=f)
            d.text((24 + f.getlength("lsm> "), y), typing + "█", fill=FG, font=f)
        return img

    lines = []
    for cmd, output in steps:
        for n in range(0, len(cmd) + 1, 3):
            frames.append(draw(lines, typing=cmd[:n]))
            durations.append(60)
        lines.append(("cmd", cmd))
        shown_out = output
        lines.extend(("out", o) for o in shown_out)
        frames.append(draw(lines))
        durations.append(1500 if len(output) > 2 else 900)
    durations[-1] = 3000
    out = ROOT / "docs" / "demo.gif"
    frames[0].save(out, save_all=True, append_images=frames[1:], duration=durations, loop=0, optimize=True)
    print(f"wrote {out} ({out.stat().st_size // 1024} KB, {len(frames)} frames)")


if __name__ == "__main__":
    main()
