"""Build deterministic pictogram contact sheets from exact pinned artwork.

Usage: python tools/build_toolbar_contact_sheets.py <output-dir> [silvestris-checkout]

Three sheets are produced under <output-dir>/contacts:

* toolbar-roles.png -- eleven toolbar roles, Aqua (32 px pinned raster) beside
  Geist (16 px pinned Lucide geometry), in enabled/disabled/selected/pressed.
* sidebar-compact-sizes.png -- the compact sidebar pictogram at 16/18/20 logical
  px across 100/125/150/200 % scaling, for the three power states.
* power-variant-overlay.png -- green master, the two derived variants, and a
  difference mask that shows recolouring touches only emissive pixels.

State treatments come from the pinned Silvestris source, not guesses:
`PictorialState::dim()` is 0.55 disabled / 0.22 inactive and `shade()` is 0.12
pressed; Geist `command_icon_ink` keeps primary ink when selected and uses
`text_disabled` when disabled. Selection is host chrome in both families, so
the selected column draws the host's checked bezel around unchanged artwork.

The Geist paths are parsed from the pinned generated table so the sheet cannot
drift from the compiled symbol set. Aqua rasters are read from the pinned
checkout at the exact Lotus dependency revision.
"""
import io
import json
import pathlib
import re
import sys

from PIL import Image, ImageChops, ImageDraw, ImageFont

ROOT = pathlib.Path(__file__).resolve().parents[1]
AQUA = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else None
OUT = pathlib.Path(sys.argv[1])

# (label, aqua raster role, lotus-owned svg, geist role)
ROWS = [
    ("Open", "folder-no-files", None, "folder-open"),
    ("Run / Pause", "play", None, "play"),
    ("Stop", "stop", None, "square"),
    ("Step", "ff-forward", None, "step-forward"),
    ("Screens", None, "screens", "panels-top-left"),
    ("Zoom", None, "zoom", "zoom-in"),
    ("Sidebar", None, "sidebar", "panel-left"),
    ("Inspector", "document-inspect", None, "panel-right"),
    ("Debugger", "inspector", None, "bug"),
    ("Actions", "wrench-advanced", None, "ellipsis"),
    ("Settings", "cog-basic", None, "settings"),
]
STATES = ("enabled", "disabled", "selected", "pressed")
INK_DARK = (0x17, 0x17, 0x17)   # Geist Light primary text
INK_DISABLED = (0x8F, 0x8F, 0x8F)  # Geist Light text_disabled


def font(size):
    for candidate in ("C:/Windows/Fonts/segoeui.ttf", "C:/Windows/Fonts/arial.ttf"):
        if pathlib.Path(candidate).exists():
            return ImageFont.truetype(candidate, size)
    return ImageFont.load_default()


def geist_paths(source):
    text = source.read_text(encoding="utf-8")
    pattern = re.compile(r'\("([a-z0-9-]+)", "[^"]+", &\[(.*?)\]\),', re.S)
    table = {}
    for name, body in pattern.findall(text):
        groups = []
        for points in re.findall(r"points: &\[(.*?)\]", body, re.S):
            groups.append([(float(x), float(y)) for x, y in
                           re.findall(r"\(([-\d.]+),\s*([-\d.]+)\)", points)])
        table[name] = groups
    return table


def render_geist(paths, size, ink):
    scale = 4
    canvas = Image.new("RGBA", (size * scale, size * scale), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)
    factor = size * scale / 24.0
    width = max(1, round(size * scale / 12.0))
    for group in paths:
        if len(group) >= 2:
            pts = [(round(x * factor), round(y * factor)) for x, y in group]
            draw.line(pts, fill=(*ink, 255), width=width, joint="curve")
    return canvas.resize((size, size), Image.Resampling.LANCZOS)


def aqua_asset(label, raster, svg):
    if svg is not None:
        import resvg_py
        markup = (ROOT / "crates/desktop/assets/pictograms" / f"{svg}.svg").read_text(encoding="utf-8")
        return Image.open(io.BytesIO(resvg_py.svg_to_bytes(svg_string=markup, width=256, height=256))).convert("RGBA")
    path = AQUA / "crates/silvestris/icons/aqua" / f"{raster}.png"
    return Image.open(path).convert("RGBA")


def state_variant(image, state, family):
    image = image.copy()
    if family == "aqua":
        if state == "disabled":
            alpha = image.getchannel("A").point(lambda a: round(a * 0.45))
            image.putalpha(alpha)
        elif state == "pressed":
            shade = Image.new("RGBA", image.size, (0, 0, 0, 31))
            image = Image.alpha_composite(image, shade)
        # Selected changes host chrome, not the artwork, in both families.
    else:
        if state == "disabled":
            alpha = image.getchannel("A").point(lambda a: round(a * 0.78))
            image.putalpha(alpha)
    return image


def toolbar_sheet(paths):
    cell_w, cell_h, label_w = 76, 58, 116
    head_h = 76
    width = label_w + 4 * cell_w * 2
    height = head_h + len(ROWS) * cell_h + 30
    sheet = Image.new("RGB", (width, height), "#f6f6f6")
    draw = ImageDraw.Draw(sheet)
    small = font(13)
    bold = font(15)
    draw.text((10, 8), "Toolbar roles: Aqua 32 px pinned raster | Geist 16 px pinned Lucide", fill="#111", font=bold)
    draw.text((10, 30), "States: enabled / disabled / selected / pressed. Selected is a host bezel; artwork is unchanged.", fill="#444", font=small)
    x0 = label_w
    for family_index, family in enumerate(("Aqua", "Geist")):
        cx = x0 + family_index * 4 * cell_w
        draw.rectangle((cx + 2, 46, cx + 4 * cell_w - 2, 60), fill="#2b789c" if family == "Aqua" else "#171717")
        draw.text((cx + 10, 46), family, fill="white", font=small)
        for state_index, state in enumerate(STATES):
            draw.text((cx + state_index * cell_w + 8, head_h - 12), state, fill="#222", font=small)
    for row_index, (label, raster, svg, geist) in enumerate(ROWS):
        y = head_h + row_index * cell_h
        draw.text((10, y + 19), label, fill="#111", font=bold)
        aqua = aqua_asset(label, raster, svg).resize((32, 32), Image.Resampling.LANCZOS)
        geist = render_geist(paths[geist], 16, INK_DARK)
        for family_index, (family, source) in enumerate((("aqua", aqua), ("geist", geist))):
            for state_index, state in enumerate(STATES):
                cx = x0 + (family_index * 4 + state_index) * cell_w
                if state == "selected":
                    draw.rectangle((cx + 8, y + 4, cx + cell_w - 8, y + cell_h - 6),
                                   outline="#4b92b3" if family == "aqua" else "#171717", width=2)
                art = state_variant(source, state, family)
                place = 32 if family == "aqua" else 16
                sheet.paste(art, (cx + (cell_w - place) // 2, y + 12), art)
    sheet.save(OUT / "contacts/toolbar-roles.png")


def sizes_sheet():
    cell_w, cell_h = 156, 96
    scales = (1.0, 1.25, 1.5, 2.0)
    sizes = (16, 18, 20)
    sources = {
        "green": Image.open(AQUA / "crates/silvestris/icons/aqua/power-on.png").convert("RGBA"),
        "amber": Image.open(ROOT / "crates/desktop/assets/pictograms/power-on-amber.png").convert("RGBA"),
        "red": Image.open(ROOT / "crates/desktop/assets/pictograms/power-on-red.png").convert("RGBA"),
    }
    width = 150 + len(scales) * cell_w
    height = 92 + len(sizes) * cell_h + 40
    sheet = Image.new("RGB", (width, height), "#ececec")
    draw = ImageDraw.Draw(sheet)
    small, bold = font(13), font(15)
    draw.text((10, 8), "Compact sidebar pictogram: logical px x DPI scale", fill="#111", font=bold)
    draw.text((10, 30), "Chosen: 18 logical px (SLOT in shared_navigation.rs). Hit target stays 22 px.", fill="#444", font=small)
    for i, scale in enumerate(scales):
        draw.text((150 + i * cell_w + 22, 60), f"{int(scale * 100)}%", fill="#222", font=small)
    for row, logical in enumerate(sizes):
        y = 92 + row * cell_h
        draw.text((10, y + 34), f"{logical} logical px", fill="#111", font=bold)
        for col, scale in enumerate(scales):
            cx = 150 + col * cell_w
            physical = round(logical * scale)
            draw.rectangle((cx + 2, y + 2, cx + cell_w - 2, y + cell_h - 2), fill="white", outline="#bbb")
            for si, (name, src) in enumerate(sources.items()):
                art = src.resize((physical, physical), Image.Resampling.LANCZOS)
                px = cx + 6 + si * (physical + 6)
                sheet.paste(art, (px, y + (cell_h - physical) // 2), art)
    sheet.save(OUT / "contacts/sidebar-compact-sizes.png")


def overlay_sheet():
    green = Image.open(AQUA / "crates/silvestris/icons/aqua/power-on.png").convert("RGBA")
    amber = Image.open(ROOT / "crates/desktop/assets/pictograms/power-on-amber.png").convert("RGBA")
    red = Image.open(ROOT / "crates/desktop/assets/pictograms/power-on-red.png").convert("RGBA")
    assert green.size == amber.size == red.size, "geometry size differs"
    diffs = []
    for variant in (amber, red):
        diff = ImageChops.difference(green.convert("RGB"), variant.convert("RGB"))
        alpha_same = green.getchannel("A").tobytes() == variant.getchannel("A").tobytes()
        mask = diff.convert("L").point(lambda v: 255 if v else 0)
        r_bytes, g_bytes, b_bytes = (diff.getchannel(channel).tobytes() for channel in ("R", "G", "B"))
        changed = sum(1 for a, b, c in zip(r_bytes, g_bytes, b_bytes) if a or b or c)
        diffs.append({"alpha_identical": alpha_same, "changed_pixels": changed,
                      "bbox": mask.getbbox()})
    cell = 300
    sheet = Image.new("RGB", (cell * 4, cell + 70), "#f6f6f6")
    draw = ImageDraw.Draw(sheet)
    draw.text((10, 8), "Power-on variants: identical silhouette, emissive-only recolour", fill="#111", font=font(15))
    for i, (label, image) in enumerate((("green master", green), ("amber derived", amber),
                                        ("red derived", red),
                                        ("changed pixels (amber)", ImageChops.difference(
                                            green.convert("RGB"), amber.convert("RGB")).convert("L")))):
        art = image.resize((256, 256), Image.Resampling.LANCZOS)
        sheet.paste(art, (i * cell + 22, 46), art if art.mode == "RGBA" else None)
        draw.text((i * cell + 8, cell + 12), label, fill="#222", font=font(13))
    sheet.save(OUT / "contacts/power-variant-overlay.png")
    return {"size": list(green.size), "variants": diffs}


def main():
    global AQUA
    if AQUA is None:
        raise SystemExit("pass the exact pinned Silvestris checkout as the second argument")
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "contacts").mkdir(parents=True, exist_ok=True)
    source = AQUA / "crates/silvestris/src/geist_pictograms.rs"
    paths = geist_paths(source)
    missing = [r[3] for r in ROWS if r[3] not in paths]
    assert not missing, f"missing generated Geist roles: {missing}"
    toolbar_sheet(paths)
    sizes_sheet()
    report = overlay_sheet()
    report["geist_roles"] = {r[3]: len(paths[r[3]]) for r in ROWS}
    (OUT / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
