"""Prepare the fixed OCR corpus locally; public downloads require --download explicitly."""

import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
import urllib.request
from pathlib import Path

from PIL import Image, ImageEnhance, ImageFilter
from pypdf import PdfReader, PdfWriter
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "tests/fixtures/ocr-eval/manifest.json"


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def image_pdf(images, destination):
    document = canvas.Canvas(str(destination), invariant=1)
    for image in images:
        width, height = (dimension * 72 / 150 for dimension in image.size)
        document.setPageSize((width, height))
        document.drawImage(ImageReader(image), 0, 0, width=width, height=height)
        document.showPage()
    document.save()


def prepare_case(source, transform, output):
    if source.suffix.lower() != ".pdf":
        with Image.open(source) as image:
            image_pdf([image.convert("RGB")], output)
        return
    if not transform:
        shutil.copyfile(source, output)
        return
    with tempfile.TemporaryDirectory() as temporary:
        prefix = Path(temporary) / "page"
        subprocess.run(
            [
                "pdftoppm",
                "-r",
                "72" if transform == "poor" else "150",
                "-png",
                str(source),
                str(prefix),
            ],
            check=True,
            capture_output=True,
            timeout=60,
        )
        images = []
        for path in sorted(Path(temporary).glob("page-*.png")):
            with Image.open(path) as original:
                image = original.convert("RGB")
            if transform in ("rotate90", "rotate180"):
                image = image.rotate(int(transform.removeprefix("rotate")), expand=True)
            elif transform == "poor":
                image = (
                    ImageEnhance.Contrast(image).enhance(0.5).filter(ImageFilter.GaussianBlur(1))
                )
            images.append(image)
        raster = Path(temporary) / "raster.pdf"
        image_pdf(images, raster)
        if transform == "mixed":
            native = PdfReader(source)
            scan = PdfReader(raster)
            writer = PdfWriter()
            writer.add_page(native.pages[0])
            for page in scan.pages[1:]:
                writer.add_page(page)
            with output.open("wb") as stream:
                writer.write(stream)
        else:
            shutil.copyfile(raster, output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--download", action="store_true", help="Download the three public samples")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    manifest = json.loads(MANIFEST.read_text())
    for source in manifest["sources"].values():
        if "url" not in source:
            continue
        path = output / source["filename"]
        if not path.exists():
            if not args.download:
                raise SystemExit(f"Missing {path.name}; supply it or opt in with --download")
            with urllib.request.urlopen(source["url"], timeout=40) as response:
                content = response.read(10 * 1024 * 1024 + 1)
            if len(content) > 10 * 1024 * 1024:
                raise ValueError(f"Sample unexpectedly large: {path.name}")
            path.write_bytes(content)
        if sha256(path) != source["sha256"]:
            raise ValueError(
                f"Public sample changed: {path.name}; review before updating its checksum"
            )
    prepared = []
    for case in manifest["cases"]:
        case = dict(case)
        source = manifest["sources"][case["source"]]
        original = ROOT / source["file"] if "file" in source else output / source["filename"]
        if sha256(original) != source["sha256"]:
            raise ValueError(f"Source changed: {case['source']}")
        destination = output / f"{case['id']}.pdf"
        # Source downloads have different names from prepared PDFs.
        prepare_case(original, case.get("transform"), destination)
        case.update(pdf=str(destination), sha256=sha256(destination))
        prepared.append(case)
    (output / "manifest.json").write_text(
        json.dumps({"cases": prepared}, ensure_ascii=False, indent=2) + "\n"
    )
    print(output / "manifest.json")


if __name__ == "__main__":
    main()
