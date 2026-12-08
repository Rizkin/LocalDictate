"""Generate rust/assets/localdictate.ico (and a PNG preview) for the neon HUD look. Needs Pillow."""
import pathlib, sys
from PIL import Image, ImageDraw

YELLOW, VOID, CYAN, MAGENTA = (252, 238, 10), (7, 7, 11), (0, 240, 255), (255, 60, 172)
ROOT = pathlib.Path(__file__).resolve().parents[1]

def draw(size: int) -> Image.Image:
    S = 1024  # supersample, then downscale
    im = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    m, c = 40, 210  # margin, chamfer
    tile = [(m + c, m), (S - m, m), (S - m, S - m - c), (S - m - c, S - m), (m, S - m), (m, m + c)]
    d.polygon(tile, fill=YELLOW)
    small = size <= 24
    heights = [0.26, 0.55, 0.80, 0.55, 0.26] if not small else [0.42, 0.80, 0.42]
    n = len(heights)
    bw = 64 if not small else 150
    pad = 250 if not small else 230
    gap = (S - 2 * pad - n * bw) / (n - 1)
    cy = S / 2
    for i, h in enumerate(heights):
        x = pad + i * (bw + gap)
        half = h * 330
        if not small and i == n // 2:
            # One restrained glitch: cyan/magenta offsets on the tallest bar only.
            d.rectangle([x - 22, cy - half + 40, x - 22 + bw, cy + half - 120], fill=CYAN)
            d.rectangle([x + 22, cy - half + 120, x + 22 + bw, cy + half - 40], fill=MAGENTA)
        d.rectangle([x, cy - half, x + bw, cy + half], fill=VOID)
    if not small:
        t, L, inset = 30, 130, 95
        d.line([(S - m - inset - L, m + inset), (S - m - inset, m + inset), (S - m - inset, m + inset + L)], fill=VOID, width=t)
        d.line([(m + inset, S - m - inset - L), (m + inset, S - m - inset), (m + inset + L, S - m - inset)], fill=VOID, width=t)
    return im.resize((size, size), Image.LANCZOS)

def main() -> None:
    # The exe embeds rust/assets/localdictate.ico; the dist-rust copy is for shortcuts.
    out = ROOT / "rust" / "assets" / "localdictate.ico"
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    imgs = [draw(s) for s in sizes]
    imgs[-1].save(out, format="ICO", sizes=[(s, s) for s in sizes], append_images=imgs[:-1])
    dist = ROOT / "dist-rust"
    if dist.is_dir():
        (dist / "localdictate.ico").write_bytes(out.read_bytes())
    preview = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "docs" / "design" / "icon-preview.png"
    sheet = Image.new("RGBA", (40 + sum(s + 24 for s in [16, 24, 32, 48, 256]), 300), (12, 13, 19, 255))
    x = 20
    for s in [16, 24, 32, 48, 256]:
        sheet.alpha_composite(draw(s), (x, 150 - s // 2))
        x += s + 24
    sheet.save(preview)
    print(out, preview)

if __name__ == "__main__":
    main()
