"""Derive Lotus's amber/red status pictograms from the pinned green master.

Usage: python scripts/derive_power_states.py <silvestris-power-on.png> [output-dir]

Only emissive green pixels are re-hued; saturation, value, alpha, geometry and
antialiasing are copied verbatim from the source. The stock PowerOff master is
used for stopped/offline rows and is not copied.
"""
import colorsys
import hashlib
import json
import pathlib
import sys

from PIL import Image

OUTPUT = pathlib.Path(__file__).resolve().parents[1] / "crates/desktop/assets/pictograms"
# Hue in turns (0..1), matching PIL's HSV convention.
VARIANTS = {"power-on-amber": 60 / 360.0, "power-on-red": 0.0}


def derive(source: pathlib.Path, hue: float) -> Image.Image:
    image = Image.open(source).convert("RGBA")
    pixels = image.load()
    for y in range(image.height):
        for x in range(image.width):
            red, green, blue, alpha = pixels[x, y]
            if alpha == 0 or not (green > red + 25 and green > blue + 25):
                continue
            _, saturation, value = colorsys.rgb_to_hsv(red / 255, green / 255, blue / 255)
            new_red, new_green, new_blue = colorsys.hsv_to_rgb(hue, saturation, value)
            pixels[x, y] = (
                round(new_red * 255),
                round(new_green * 255),
                round(new_blue * 255),
                alpha,
            )
    return image


def main() -> None:
    source = pathlib.Path(sys.argv[1])
    output = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else OUTPUT
    output.mkdir(parents=True, exist_ok=True)
    digest = hashlib.sha256(source.read_bytes()).hexdigest()
    provenance = {"source": str(source), "source_sha256": digest, "variants": {}}
    for name, hue in VARIANTS.items():
        target = output / f"{name}.png"
        derive(source, hue).save(target)
        provenance["variants"][name] = {
            "file": target.name,
            "hue_turns": hue,
            "sha256": hashlib.sha256(target.read_bytes()).hexdigest(),
            "algorithm": "re-hue green-dominant emissive pixels only; preserve S, V, alpha",
        }
        print(target)
    (output / "provenance.json").write_text(
        json.dumps(provenance, indent=2) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
