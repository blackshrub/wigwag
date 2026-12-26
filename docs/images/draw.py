"""Draws the pictures of the README: python draw.py <folder with the fonts>

Needs fonttools and uharfbuzz, and two fonts under the Open Font License from github.com/google/fonts:
bricolage.ttf (Bricolage Grotesque, variable) and plexmono.ttf (IBM Plex Mono Medium). Text becomes outlines,
so it looks the same everywhere. The numbers of the charts are in FIELD and STORAGE, from docs/comparison.md
and bench/storage/README.md.
"""

import math
import sys
from pathlib import Path

import uharfbuzz as hb

HERE, FONTS = Path(__file__).parent, Path(sys.argv[1] if len(sys.argv) > 1 else ".")
INK, NIGHT, CREAM, RED, CRAB, MIST = "#0E1A30", "#16264A", "#FFF4DF", "#E23D28", "#F4683A", "#B9C7E4"
# The General Service Code of 1864. 1 is a wave to the right, 2 a wave to the left.
CODE = {"W": "1121", "I": "1", "G": "2211", "A": "22"}

faces = {name: hb.Face(hb.Blob.from_file_path(str(FONTS / f"{name}.ttf"))) for name in ("bricolage", "plexmono")}


def text(words, x, y, size, fill, weight=700, face="bricolage", anchor="start", extra=""):
    font = hb.Font(faces[face])
    if face == "bricolage":
        font.set_variations({"wght": weight, "opsz": min(96, max(12, size)), "wdth": 100})
    line = hb.Buffer()
    line.add_str(words)
    line.guess_segment_properties()
    hb.shape(font, line, {"kern": True, "liga": True, "tnum": True})
    scale, at, shapes = size / faces[face].upem, 0, []
    for info, pos in zip(line.glyph_infos, line.glyph_positions):
        pen = []
        put = lambda c: lambda *p: pen.append(
            c + " ".join(f"{(v + (at if i % 2 == 0 else 0)) * scale * (1 if i % 2 == 0 else -1):.1f}" for i, v in enumerate(p))
        )
        draw = hb.DrawFuncs()
        draw.set_move_to_func(lambda px, py, _: put("M")(px, py))
        draw.set_line_to_func(lambda px, py, _: put("L")(px, py))
        draw.set_quadratic_to_func(lambda a, b, px, py, _: put("Q")(a, b, px, py))
        draw.set_cubic_to_func(lambda a, b, d, e, px, py, _: put("C")(a, b, d, e, px, py))
        draw.set_close_path_func(lambda _: pen.append("Z"))
        font.draw_glyph(info.codepoint, draw, None)
        shapes.append("".join(pen))
        at += pos.x_advance
    width = at * scale
    x -= {"start": 0, "middle": width / 2, "end": width}[anchor]
    return f'<path transform="translate({x:.1f} {y:.1f})" fill="{fill}" {extra} d="{"".join(shapes)}"/>'


def svg(name, w, h, body, title, css=""):
    calm = "@media (prefers-reduced-motion:reduce){*{animation:none!important}.live{display:none}.calm{display:inline}}"
    style = f"<style>.calm{{display:none}}{css}{calm}</style>" if css else ""
    (HERE / name).write_text(
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" role="img" aria-label="{title}"><title>{title}</title>'
        f"{style}{body}</svg>\n"
    )


def bubble(x, y, s, fill=RED):
    """The square in the middle of the flag, with the tail of a chat bubble."""
    r, t = s * 0.16, s * 0.26
    return (
        f'<path fill="{fill}" d="M{x + r:.1f} {y:.1f}h{s - 2 * r:.1f}q{r:.1f} 0 {r:.1f} {r:.1f}v{s - 2 * r:.1f}q0 {r:.1f} {-r:.1f} {r:.1f}'
        f'h{-(s - 2 * r - t):.1f}l{-t:.1f} {t:.1f}v{-t:.1f}q{-r:.1f} 0 {-r:.1f} {-r:.1f}v{-(s - 2 * r):.1f}q0 {-r:.1f} {r:.1f} {-r:.1f}z"/>'
    )


def outline(points):
    return "M" + "L".join(f"{x:.1f} {y:.1f}" for x, y in points) + "z"


def along(corners, step=5):
    """Points on the lines between the corners, close enough together to bend with the cloth."""
    out = []
    for (ax, ay), (bx, by) in zip(corners, corners[1:] + corners[:1]):
        n = max(1, round(math.hypot(bx - ax, by - ay) / step))
        out += [(ax + (bx - ax) * i / n, ay + (by - ay) * i / n) for i in range(n)]
    return out


def flag(key, still=False, size=100, frames=8, beat=1.7):
    """A square flag in the wind, with the pole at x = 0. It stands still for people who switched motion off."""
    turn = 2 * math.pi
    lift = lambda x, t: 0.06 * size * (max(0, x) / size) ** 0.8 * math.sin(turn * (1.1 * x / size - t))
    bend = lambda points, t: outline([(x - 0.35 * abs(lift(x, t)), y + lift(x, t)) for x, y in points])
    cloth = along([(0, 0), (size, 0), (size, size), (0, size)], 7)
    b, r = size * 0.3, size * 0.05
    c = b + size * 0.4
    corner = lambda x, y, a: [(x + r * math.cos(math.radians(a + d)), y + r * math.sin(math.radians(a + d))) for d in (0, 30, 60, 90)]
    mark = corner(b + r, b + r, 180) + corner(c - r, b + r, 270) + corner(c - r, c - r, 0)
    mark += [(b + size * 0.15, c), (b + size * 0.04, c + size * 0.11), (b + size * 0.04, c - 0.5)] + [(b, c - r)]
    parts = [(cloth, CREAM), (along(mark, 5), RED), (cloth, f"url(#{key}f)")]
    calm = "".join(f'<path fill="{fill}" d="{bend(points, 0.1)}"/>' for points, fill in parts)
    fold = (
        f'<linearGradient id="{key}f" gradientUnits="userSpaceOnUse" x1="0" x2="{size / 1.1:.1f}" y1="0" y2="{size * 0.12:.0f}" spreadMethod="repeat">'
        f'<stop stop-color="{INK}" stop-opacity=".02"/><stop offset=".45" stop-color="{INK}" stop-opacity=".2"/>'
        f'<stop offset=".8" stop-color="{INK}" stop-opacity="0"/><stop offset="1" stop-color="{INK}" stop-opacity=".02"/>'
    )
    if still:
        return f'<defs>{fold}</linearGradient><g id="{key}">{calm}</g></defs>'
    fold += f'<animateTransform attributeName="gradientTransform" type="translate" from="0" to="{size / 1.1:.1f}" dur="{beat}s" repeatCount="indefinite"/>'
    live = "".join(
        f'<path fill="{fill}" d="{bend(points, 0)}"><animate attributeName="d" dur="{beat}s" repeatCount="indefinite" '
        f'values="{";".join(bend(points, i / frames) for i in range(frames + 1))}"/></path>'
        for points, fill in parts
    )
    return f'<defs>{fold}</linearGradient><g id="{key}"><g class="live">{live}</g><g class="calm">{calm}</g></g></defs>'


def pole(length, size, key="flag"):
    return (
        f'<rect x="-3" y="{-length}" width="6" height="{length + 26}" rx="3" fill="#C98B4B"/><circle cy="{-length - 3}" r="6" fill="#F7C65B"/>'
        f'<use href="#{key}" transform="translate(3 {-length + 4}) scale({size / 100})"/>'
    )


def pigeon():
    """A carrier pigeon in the cap of the Signal Corps. Its feet stand at y = 70, its wing holds the pole at (66, -14)."""
    body, dark, light = "#A9BAE3", "#7F93C9", "#D9E3FA"
    foot = lambda x: f'<path d="M{x} 46v22m-11 2l11 -3l9 3m-9 -3l-2 5" stroke="#FF8A66" stroke-width="4.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>'
    return (
        f'<defs><linearGradient id="neck" x1="0" y1="0" x2="1" y2="1"><stop stop-color="#5CC9B5"/><stop offset=".55" stop-color="#8C7BE0"/><stop offset="1" stop-color="{body}"/></linearGradient></defs>'
        + foot(0) + foot(20)
        + f'<path d="M44 8L104 34q5 3 0 7L92 50q-3 3 -8 2L36 44z" fill="{dark}"/><path d="M50 16L98 38M46 26L88 46" stroke="{body}" stroke-width="3" stroke-linecap="round"/>'
        f'<path d="M-37 -44C-42 -20 -46 -6 -42 12C-36 40 -12 54 14 54C44 54 62 38 58 16C54 -6 32 -14 22 -24C15 -31 13 -38 13 -46z" fill="{body}"/>'
        f'<path d="M-42 4C-42 34 -16 54 14 54C22 54 30 53 36 50C10 46 -10 30 -14 2C-22 8 -34 9 -42 4z" fill="{light}"/>'
        f'<path d="M-37 -42C-41 -22 -45 -10 -43 5C-30 12 -8 2 22 -24C15 -31 13 -38 13 -46z" fill="url(#neck)"/>'
        f'<circle cx="-12" cy="-48" r="25.5" fill="{body}"/><path d="M-35 -52L-57 -42q-3 2 1 3L-33 -38z" fill="#F7C65B"/><ellipse cx="-36" cy="-51" rx="5.5" ry="4.5" fill="#fff"/>'
        f'<circle cx="-18" cy="-49" r="10.5" fill="#fff"/><g class="look"><circle cx="-18" cy="-49" r="5.6" fill="{INK}"/><circle cx="-16.2" cy="-51.2" r="1.9" fill="#fff"/></g>'
        f'<path d="M-38 -62L-33 -90Q-14 -98 8 -89L13 -61Q-12 -72 -38 -62z" fill="#33508F"/><path d="M-38 -62Q-12 -72 13 -61l-1.6 -8Q-12 -80 -36.5 -70z" fill="#F7C65B"/>'
        f'<path d="M-39 -64Q-60 -60 -65 -47Q-50 -54 -20 -61Q-28 -66 -39 -64z" fill="#22386B"/><g transform="translate(-20 -89) scale(.62)">{bubble(0, 0, 18)}</g>'
    )


def wing():
    """The wing lies over the pole, with three feathers as fingers."""
    dark, body = "#7F93C9", "#A9BAE3"
    return (
        f'<path d="M4 2C16 -14 40 -18 62 -24C72 -26 76 -18 70 -13C80 -14 80 -3 71 -2C77 2 73 10 65 9C50 30 14 34 4 2z" fill="{dark}"/>'
        f'<path d="M14 4C26 -6 42 -9 56 -12M20 13C32 6 44 2 56 -1" stroke="{body}" stroke-width="3" stroke-linecap="round" fill="none"/>'
    )


def timing(word, step=0.5, gap=0.5, rest=2.6):
    """When each wave of the word starts, and how long the whole round takes."""
    at, waves, letters = 0.6, [], []
    for letter in word:
        begin = at
        for motion in CODE[letter]:
            waves.append((at, at + step, 1 if motion == "1" else -1))
            at += step
        letters.append((begin, at))
        at += gap
    return waves, letters, at + rest


def banner(name, w, h, scene):
    waves, letters, total = timing("WIGWAG")
    pct = lambda t: f"{t / total * 100:.2f}%"
    wave = "0%{transform:rotate(0)}" + "".join(
        f"{pct(a)}{{transform:rotate(0)}}{pct((a + b) / 2)}{{transform:rotate({62 * d}deg)}}{pct(b)}{{transform:rotate(0)}}" for a, b, d in waves
    )
    look = "0%{transform:translate(0)}" + "".join(
        f"{pct(a)}{{transform:translate(0)}}{pct((a + b) / 2)}{{transform:translate({4 * d}px,1px)}}{pct(b)}{{transform:translate(0)}}" for a, b, d in waves
    )
    css = (
        f"@keyframes wave{{{wave}100%{{transform:rotate(0)}}}}@keyframes look{{{look}100%{{transform:translate(0)}}}}"
        "@keyframes star{50%{opacity:.15}}"
        f".wave{{animation:wave {total:.2f}s cubic-bezier(.45,.05,.55,.95) infinite backwards}}.look{{animation:look {total:.2f}s ease-in-out infinite}}"
        ".star{animation:star 3.4s ease-in-out infinite}"
    )
    row, x, y, mark = "", scene["code_x"], scene["code_y"], 0
    for (begin, end), letter in zip(letters, "WIGWAG"):
        width = 15 * len(CODE[letter])
        off = pct(total - 0.35)
        css += f"@keyframes l{mark}{{0%,{pct(begin)}{{opacity:.28}}{pct(begin + 0.1)},{off}{{opacity:1}}100%{{opacity:.28}}}}"
        row += text(letter, x + width / 2 - 3, y, 21, CREAM, face="plexmono", anchor="middle", extra=f'style="animation:l{mark} {total:.2f}s infinite"')
        for i, motion in enumerate(CODE[letter]):
            a = waves[mark + i][0]
            css += f"@keyframes m{mark + i}{{0%,{pct(a)}{{opacity:.22}}{pct(a + 0.2)},{off}{{opacity:1}}100%{{opacity:.22}}}}"
            lean = 5 if motion == "1" else -5
            row += (
                f'<path d="M{x + i * 15 + 4 - lean / 2:.1f} {y + 27}l{lean} -14" stroke="{"#F7C65B" if motion == "1" else "#FF8A66"}" stroke-width="4.5" '
                f'stroke-linecap="round" style="animation:m{mark + i} {total:.2f}s infinite"/>'
            )
        mark += len(CODE[letter])
        x += width + 24
    stars = "".join(
        f'<circle class="star" cx="{(i * 379 + 90) % w}" cy="{(i * 83 + 22) % int(h * 0.42)}" r="{1 + (i * 7 % 3) * 0.45:.2f}" fill="#fff" opacity=".7" style="animation-delay:{-(i * 0.7) % 3.4:.1f}s"/>'
        for i in range(34)
    )
    hill = lambda d, fill: f'<path d="{d}" fill="{fill}"/>'
    b = h
    body = (
        f'<defs><linearGradient id="sky" x1="0" y1="0" x2="0" y2="1"><stop stop-color="#0B1528"/><stop offset=".5" stop-color="#1C2F5C"/>'
        f'<stop offset=".74" stop-color="#7C4A6B"/><stop offset=".9" stop-color="#F08A5D"/></linearGradient>'
        f'<radialGradient id="sun"><stop stop-color="#FFD9A0" stop-opacity=".9"/><stop offset="1" stop-color="#F08A5D" stop-opacity="0"/></radialGradient>'
        f'<clipPath id="frame"><rect width="{w}" height="{h}" rx="22"/></clipPath></defs><g clip-path="url(#frame)">'
        f'<rect width="{w}" height="{h}" fill="url(#sky)"/>{stars}<circle cx="{w * 0.56:.0f}" cy="{b - 96}" r="230" fill="url(#sun)"/>'
        + hill(f"M0 {b - 120}Q160 {b - 176} 330 {b - 128}T640 {b - 150}T960 {b - 126}T{w} {b - 168}V{b}H0z", "#5A4470")
        + scene["far"]
        + hill(f"M0 {b - 78}Q220 {b - 60} 420 {b - 98}T800 {b - 92}T1100 {b - 70}T{w} {b - 96}V{b}H0z", "#2C3563")
        + scene["mid"]
        + hill(f"M0 {b - 30}Q300 {b - 70} 640 {b - 34}Q820 {b - 20} 960 {b - 74}Q1090 {b - 112} {w} {b - 60}V{b}H0z", INK)
        + scene["near"]
        + scene["words"]
        + row
        + "</g>"
    )
    svg(name, w, h, body, "Wigwag: a carrier pigeon waves a signal flag that spells W, I, G, W, A, G, and flags on far hills pass it on", css)


def relay(x, y, scale, delay):
    """A smaller flag on a hill that repeats the message a moment later."""
    return (
        f'<g transform="translate({x} {y}) scale({scale})"><path d="M-24 40L-8 -4H8L24 40z" fill="{INK}"/>'
        f'<g class="wave" style="animation-delay:{delay}s">{pole(120, 74)}</g></g>'
    )


def words(x, y, size):
    return (
        text("Wigwag", x, y, size, CREAM, 800)
        + text("The WhatsApp gateway that tells you", x + 4, y + size * 0.47, size * 0.232, "#DCE5F8", 500)
        + text("what really happened to your message.", x + 4, y + size * 0.47 + size * 0.31, size * 0.232, "#DCE5F8", 500)
    )


def journey():
    """One message from the disk to the reader, with a power cut on the way."""
    w, h, y, total = 1280, 330, 176, 11
    stops = [
        ("Queued", "on disk first", 130, 0.6),
        ("Sending", "handed to WhatsApp", 385, 1.9),
        ("Accepted", "WhatsApp answered", 640, 6.4),
        ("Delivered", "on their phone", 895, 7.7),
        ("Read", "they opened it", 1150, 9.0),
    ]
    pct = lambda t: f"{t / total * 100:.2f}%"
    css = ""
    body = flag("flag") + f'<rect width="{w}" height="{h}" rx="22" fill="{INK}"/><path d="M130 {y}H1150" stroke="#33466F" stroke-width="4" stroke-dasharray="2 12" stroke-linecap="round"/>'
    for i, (name, about, x, at) in enumerate(stops):
        css += f"@keyframes up{i}{{0%,{pct(at)}{{transform:translateY(46px);opacity:0}}{pct(at + 0.35)},{pct(total - 0.4)}{{transform:none;opacity:1}}100%{{transform:none;opacity:0}}}}"
        body += (
            f'<g transform="translate({x} {y})"><clipPath id="c{i}"><rect x="-30" y="-110" width="100" height="110"/></clipPath><g clip-path="url(#c{i})">'
            f'<g style="animation:up{i} {total}s cubic-bezier(.3,1.4,.5,1) infinite">{pole(84, 48)}</g></g>'
            f'<circle r="11" fill="{INK}" stroke="{CREAM}" stroke-width="4"/></g>'
            + text(name, x, y + 52, 27, CREAM, 700, anchor="middle")
            + text(about, x, y + 80, 18, MIST, 500, anchor="middle")
        )
    # The bubble goes to the second stop, the light goes out, and the same message goes on.
    path = [(0, 130, 0), (0.5, 130, 1), (0.9, 130, 1), (1.8, 385, 1), (2.6, 385, 1), (3.3, 512, 1), (3.35, 512, 0), (5.0, 385, 0), (5.2, 385, 1), (6.3, 640, 1)]
    path += [(6.9, 640, 1), (7.6, 895, 1), (8.2, 895, 1), (8.9, 1150, 1), (10.4, 1150, 1), (10.7, 1150, 0), (11, 1150, 0)]
    css += "@keyframes go{" + "".join(f"{pct(t)}{{transform:translateX({x}px);opacity:{o}}}" for t, x, o in path) + "}"
    css += f"@keyframes dark{{0%,{pct(3.3)}{{opacity:0}}{pct(3.36)},{pct(4.7)}{{opacity:.72}}{pct(4.95)},100%{{opacity:0}}}}"
    css += f"@keyframes bolt{{0%,{pct(3.2)}{{opacity:0;transform:scale(.4)}}{pct(3.36)},{pct(4.7)}{{opacity:1;transform:none}}{pct(4.95)},100%{{opacity:0;transform:none}}}}"
    css += f"@keyframes back{{0%,{pct(4.95)}{{opacity:0}}{pct(5.2)},{pct(6.6)}{{opacity:1}}{pct(6.9)},100%{{opacity:0}}}}"
    css += f".still{{opacity:0}}@media (prefers-reduced-motion:reduce){{.still{{opacity:1}}}}"
    body += (
        f'<g style="animation:go {total}s ease-in-out infinite"><g transform="translate(-15 {y - 15})">{bubble(0, 0, 30)}</g></g>'
        f'<rect class="still" style="opacity:0;animation:dark {total}s infinite" width="{w}" height="{h}" rx="22" fill="#050A14"/>'
        f'<g transform="translate(512 {y - 34})"><g style="opacity:0;animation:bolt {total}s infinite"><path d="M10 -42L-22 8H-2L-10 44L24 -10H4z" fill="#F7C65B"/>'
        + text("power cut", 0, -58, 21, "#F7C65B", 700, anchor="middle")
        + f'</g></g><g style="opacity:0;animation:back {total}s infinite">'
        + text("back on: same message id, so it arrives once", 512, y - 116, 21, "#F7C65B", 700, anchor="middle")
        + "</g>"
        + text("GET /v1/devices/shop/messages/3EB048A9726226254BACAA", w / 2, h - 28, 17, "#8FA3CC", face="plexmono", anchor="middle")
    )
    svg("journey.svg", w, h, body, "A message goes from queued to sending, accepted, delivered and read. After a power cut it goes on with the same id", css)


# Name, MB at rest, MB with one browser open. From bench/gateways/field.json.
FIELD = [
    ("Wigwag", 21.7, 0),
    ("WuzAPI", 27, 0),
    ("waxum", 31.1, 0),
    ("GOWA", 42.2, 0),
    ("Evolution Go, PostgreSQL", 90.2, 0),
    ("WPPConnect Server", 148.1, 488.8),
    ("OpenWA", 182.6, 0),
    ("Evolution API, PostgreSQL, Redis", 309.5, 0),
    ("WAHA, engine GOWS", 528, 0),
    ("WAHA as it comes", 574.1, 939.1),
]
STORAGE = [("Wigwag journal", 27043), ("fjall 3.1", 10463), ("redb 5.0", 9592), ("SQLite, tuned", 8859), ("LMDB", 7893)]
# Bars of ours and of the others, on the dark card that every picture has.
OURS, THEIRS = "#F0553D", "#7F8FB3"


def bar(x, y, width, height, fill):
    r = min(4, width / 2)
    return f'<path fill="{fill}" d="M{x} {y}h{width - r:.1f}q{r} 0 {r} {r}v{height - 2 * r}q0 {r} {-r} {r}h{-(width - r):.1f}z"/>'


def journey_narrow():
    """The same story for a phone, from top to bottom and standing still."""
    w, h = 390, 560
    stops = [("Queued", "on disk first"), ("Sending", "handed to WhatsApp"), ("Accepted", "WhatsApp answered"), ("Delivered", "on their phone"), ("Read", "they opened it")]
    ys = [92, 176, 330, 414, 498]
    body = flag("flag") + f'<rect width="{w}" height="{h}" rx="20" fill="{INK}"/><path d="M66 {ys[0]}V{ys[-1]}" stroke="#33466F" stroke-width="4" stroke-dasharray="2 12" stroke-linecap="round"/>'
    for (name, about), y in zip(stops, ys):
        body += f'<g transform="translate(66 {y})">{pole(58, 38)}<circle r="10" fill="{INK}" stroke="{CREAM}" stroke-width="4"/></g>'
        body += text(name, 132, y - 8, 25, CREAM, 700) + text(about, 132, y + 16, 17, MIST, 500)
    body += '<g transform="translate(66 243) scale(.62)"><path d="M10 -42L-22 8H-2L-10 44L24 -10H4z" fill="#F7C65B"/></g>'
    body += text("Power cut", 132, 240, 20, "#F7C65B", 700) + text("It goes on with the same id,", 132, 262, 16, "#F7C65B", 500) + text("so the message arrives once.", 132, 282, 16, "#F7C65B", 500)
    svg("journey-narrow.svg", w, h, body, "A message goes from queued to sending, accepted, delivered and read. After a power cut it goes on with the same id", ".x{opacity:1}")


def overview_narrow():
    w, h = 390, 742
    rows = [("Your app", "254 operations over HTTP"), ("Your old client", "same paths, same fields"), ("Your AI agent", "251 tools over MCP"), ("Your screen", "live events"), ("Your server", "signed webhooks")]
    inside = [("Keys and limits", "new chats are paced"), ("Queue on disk", "stored first, sent once"), ("Rules, blasts, schedules", "with opt-outs"), ("Media and calls", "converted, recorded")]
    body = flag("flag") + f'<rect width="{w}" height="{h}" rx="20" fill="{INK}"/>'
    for i, (name, about) in enumerate(rows):
        y = 20 + i * 54
        body += f'<rect x="20" y="{y}" width="350" height="46" rx="11" fill="{NIGHT}"/>' + text(name, 34, y + 29, 17, CREAM, 700) + text(about, 356, y + 29, 14.5, MIST, 500, anchor="end")
    body += f'<g transform="translate(187 296)">{bubble(0, 0, 16)}</g><rect x="20" y="326" width="350" height="326" rx="18" fill="{CREAM}"/><g transform="translate(44 396)">{pole(46, 38)}</g>'
    body += text("Wigwag", 100, 374, 32, INK, 800) + text("one program, one folder", 100, 397, 15, "#4A5674", 500)
    for i, (name, about) in enumerate(inside):
        y = 418 + i * 57
        body += f'<rect x="34" y="{y}" width="322" height="50" rx="10" fill="#fff"/>' + text(name, 46, y + 22, 16.5, INK, 700) + text(about, 46, y + 41, 14.5, "#4A5674", 500)
    body += f'<g transform="translate(187 662)">{bubble(0, 0, 16)}</g><rect x="20" y="690" width="350" height="38" rx="11" fill="{NIGHT}"/>' + text("WhatsApp, as a linked device", 195, 715, 16.5, CREAM, 700, anchor="middle")
    svg("overview-narrow.svg", w, h, body, "Apps, clients of other gateways, AI agents, live events and webhooks connect to one Wigwag program, which talks to WhatsApp as a linked device", ".x{opacity:1}")


def field(name, w, row, left, top, size):
    """Memory of every gateway. On a phone the name stands above its bar, on a wide screen in front of it."""
    phone, most, h = left == 0, max(max(rest, full) for _, rest, full in FIELD), top + row * len(FIELD) + 22
    reach = w - left - (134 if phone else 330)
    body = f'<rect width="{w}" height="{h}" rx="20" fill="{INK}"/><g transform="translate({22 if phone else 40} 0)">'
    body += text("Memory before a number is linked", 0, top - 34, size + (3 if phone else 5), CREAM, 800)
    for i, (gateway, rest, full) in enumerate(FIELD):
        y, own = top + i * row, i == 0
        at = y + (26 if phone else 0)
        body += text(gateway, 0, y + (17 if phone else 19), size, CREAM, 800 if own else 500)
        if full:
            body += bar(left, at, reach * full / most, 26, "#3A4870")
        body += bar(left, at, max(5, reach * rest / most), 26, OURS if own else THEIRS)
        end = left + reach * max(rest, full) / most + 12
        body += text(f"{rest:.0f} MB", end, at + (13 if full and phone else 19), size, CREAM if own else MIST, 800 if own else 600)
        if full:
            body += text(f"{full:.0f} with a browser" if not phone else f"{full:.0f} with browser", end + (0 if phone else 76), at + (29 if phone else 19), size - (3 if phone else 1), MIST, 500)
    svg(name, w, h, body + "</g>", "Memory before a number is linked: " + ", ".join(f"{n} {r:.0f} MB" + (f", {f:.0f} MB with one browser open" if f else "") for n, r, f in FIELD))


def charts():
    field("numbers.svg", 960, 42, 300, 84, 18)
    field("numbers-narrow.svg", 390, 66, 0, 74, 16)
    body = f'<rect width="960" height="282" rx="20" fill="{INK}"/><g transform="translate(40 28)">'
    for i, (name, value) in enumerate(STORAGE):
        y, width = 6 + i * 44, 560 * value / STORAGE[0][1]
        body += text(name, 0, y + 20, 19, CREAM, 700 if i == 0 else 500) + bar(200, y, width, 28, OURS if i == 0 else THEIRS)
        body += text(f"{value:,}", 212 + width, y + 20, 18, CREAM if i == 0 else MIST, 700)
    svg("../../bench/storage/writes.svg", 960, 282, body + "</g>", "Confirmed writes per second for 64 callers: " + ", ".join(f"{n} {v:,}" for n, v in STORAGE))


def overview():
    """What connects to the one program, and what sits inside it."""
    w, h = 1280, 560
    left = [
        ("Your app", "HTTP: 254 operations under /v1"),
        ("Your old client", "the paths of GOWA, others follow"),
        ("Your AI agent", "MCP: 251 of them as tools"),
        ("Your screen", "live events, continued where you left"),
        ("Your server", "signed webhooks, repeated for hours"),
    ]
    inside = [
        ("Keys and limits", "what each key may do, new chats paced"),
        ("Queue on disk", "stored first, sent once"),
        ("Rules, blasts, schedules", "with opt-outs and a result per person"),
        ("Media and calls", "files converted once, calls recorded"),
    ]
    css = "@keyframes there{0%{transform:translateX(0);opacity:0}12%,88%{opacity:1}100%{transform:translateX(92px);opacity:0}}"
    css += "@keyframes home{0%{transform:translateX(92px);opacity:0}12%,88%{opacity:1}100%{transform:translateX(0);opacity:0}}"
    css += "@keyframes both{0%{transform:translateX(0);opacity:0}6%,44%{opacity:1}50%{transform:translateX(84px);opacity:0}56%,94%{opacity:1}100%{transform:translateX(0);opacity:0}}"
    body = flag("flag") + f'<rect width="{w}" height="{h}" rx="22" fill="{INK}"/>'
    for i, (name, about) in enumerate(left):
        y, back = 40 + i * 98, i > 2
        body += f'<rect x="36" y="{y}" width="392" height="82" rx="14" fill="{NIGHT}"/>' + text(name, 60, y + 36, 24, CREAM, 700) + text(about, 60, y + 62, 17, MIST, 500)
        body += f'<path d="M436 {y + 41}h100" stroke="#3B5083" stroke-width="3" stroke-dasharray="1 9" stroke-linecap="round"/>'
        body += f'<g style="animation:{"home" if back else "there"} 2.6s {-i * 0.55:.2f}s ease-in-out infinite"><g transform="translate(434 {y + 33})">{bubble(0, 0, 15, "#F7C65B" if back else RED)}</g></g>'
    body += f'<rect x="548" y="40" width="424" height="474" rx="20" fill="{CREAM}"/><g transform="translate(588 134)">{pole(62, 50)}</g>'
    body += text("Wigwag", 660, 102, 44, INK, 800) + text("one program, one folder", 660, 131, 17, "#4A5674", 500)
    for i, (name, about) in enumerate(inside):
        y = 172 + i * 82
        body += f'<rect x="572" y="{y}" width="376" height="70" rx="12" fill="#fff"/>' + text(name, 592, y + 31, 21, INK, 700) + text(about, 592, y + 55, 16, "#4A5674", 500)
    body += f'<path d="M980 277h96" stroke="#3B5083" stroke-width="3" stroke-dasharray="1 9" stroke-linecap="round"/><g style="animation:both 4s ease-in-out infinite"><g transform="translate(982 269)">{bubble(0, 0, 15)}</g></g>'
    body += f'<rect x="1088" y="152" width="156" height="250" rx="26" fill="{NIGHT}" stroke="{MIST}" stroke-width="5"/><rect x="1142" y="166" width="48" height="6" rx="3" fill="{MIST}"/>'
    for y, x, width, fill in ((196, 1106, 84, "#3B5083"), (232, 1130, 96, "#5C79BE"), (268, 1106, 68, "#3B5083"), (304, 1146, 80, "#5C79BE")):
        body += f'<rect x="{x}" y="{y}" width="{width}" height="26" rx="9" fill="{fill}"/>'
    body += text("their phone", 1166, 370, 17, MIST, 500, anchor="middle") + text("linked device", 1028, 254, 15, MIST, 500, anchor="middle")
    svg("overview.svg", w, h, body, "Apps, clients of other gateways, AI agents, live events and webhooks connect to one Wigwag program, which talks to WhatsApp as a linked device", css)


def site():
    """The flag and the pigeon for the website, where the page itself moves them."""
    art = HERE / "../../site/src/art"
    plain = flag("flag", still=True).replace("<defs>", "").replace("</defs>", "")
    grad, cloth = plain.split("</linearGradient>")
    (art / "flag.svg").write_text(f'<svg xmlns="http://www.w3.org/2000/svg"><defs>{grad}</linearGradient><symbol id="flag" overflow="visible">{cloth}</symbol></defs></svg>\n')
    bird = f'<g transform="translate(66 -14)"><g class="arm">{pole(142, 92)}</g></g>{pigeon()}{wing()}'
    (art / "pigeon.svg").write_text(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="-75 -175 260 250" overflow="visible" aria-hidden="true">{bird}</svg>\n')
    (HERE / "../../site/public/icon.svg").write_bytes((HERE / "logo.svg").read_bytes())


def main():
    # The hill is at y = 354 where the pigeon stands.
    near = flag("flag") + f'<g transform="translate(985 272) scale(1.18)"><g transform="translate(66 -14)"><g class="wave">{pole(142, 92)}</g></g>{pigeon()}{wing()}</g>'
    scene = {
        "far": relay(668, 290, 0.24, 2.0),
        "mid": relay(800, 320, 0.42, 1.0),
        "near": near,
        "words": words(64, 158, 128),
        "code_x": 68,
        "code_y": 316,
    }
    banner("banner.svg", 1280, 440, scene)
    icon = flag("flag", still=True) + f'<rect width="256" height="256" rx="56" fill="{INK}"/><g transform="translate(80 216) rotate(9)">'
    icon += f'<rect x="-7" y="-168" width="14" height="188" rx="7" fill="#C98B4B"/><circle cy="-171" r="11.5" fill="#F7C65B"/><use href="#flag" transform="translate(7 -160) scale(1.2)"/></g>'
    svg("logo.svg", 256, 256, icon, "Wigwag")
    journey()
    journey_narrow()
    overview()
    overview_narrow()
    charts()
    site()


main()
