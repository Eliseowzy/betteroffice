"""Compare PDF ink positions with the matching 72 dpi native screen exports.

    cargo run -p betteroffice-docx --features pdf --example pdf_agreement -- --default-fonts OUT INPUT
    python3 tools/word-parity/screen_pdf.py OUT

Requires Pillow and pypdfium2. This measures geometry, not color fidelity or
agreement with Word. A white page only matches another white page.
"""
import argparse
from pathlib import Path

import pypdfium2 as pdf
from PIL import Image, ImageChops, ImageFilter


def mask(image):
    page = Image.new("RGB", image.size, "white")
    page.paste(image, mask=image.getchannel("A") if "A" in image.getbands() else None)
    return page.convert("L").point(lambda level: 255 if level < 245 else 0)


def unmatched(ink, reference):
    # Allow a two-pixel neighborhood for hinting and thin antialiased borders.
    excess = ImageChops.subtract(ink, reference.filter(ImageFilter.MaxFilter(5)))
    return excess.histogram()[255] / max(1, ink.histogram()[255])


def compare(path):
    document = pdf.PdfDocument(path)
    try:
        for index in range(len(document)):
            name = path.with_suffix(f".page{index + 1}.png")
            with Image.open(name) as image:
                screen = mask(image)
            page = document[index]
            try:
                rendered = mask(page.render(scale=1).to_pil())
            finally:
                page.close()
            if max(abs(a - b) for a, b in zip(screen.size, rendered.size)) > 1:
                raise ValueError(f"{name} page size {screen.size} vs {rendered.size}")
            if screen.size != rendered.size:
                size = tuple(max(a, b) for a, b in zip(screen.size, rendered.size))
                screen, rendered = (m.crop((0, 0, *size)) for m in (screen, rendered))
            yield name, max(unmatched(screen, rendered), unmatched(rendered, screen))
    finally:
        document.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directories", nargs="+", type=Path)
    args = parser.parse_args()
    count = failed = 0
    for directory in args.directories:
        files = sorted(directory.glob("*.pdf"))
        if not files:
            parser.error(f"no native PDF exports in {directory}")
        remaining = set(directory.glob("*.page*.png"))
        for path in files:
            for name, drift in compare(path):
                remaining.remove(name)
                count += 1
                if drift > 0:
                    print(f"{name} unmatched ink {drift:.4%}")
                    failed += 1
        if remaining:
            parser.error(f"{len(remaining)} screen pages have no PDF page, including {min(remaining)}")
    print(f"Screen and PDF ink positions aligned on {count - failed}/{count} pages")
    return int(failed != 0 or count == 0)


if __name__ == "__main__":
    raise SystemExit(main())
