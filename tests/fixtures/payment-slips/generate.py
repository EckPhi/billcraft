"""Synthetic, non-payable test forms; never customer documents. Regenerate in a temporary venv.
Dependencies: reportlab, pillow, qrcode. Poppler required for raster variants.
"""

import json
import subprocess
import tempfile
from pathlib import Path

import qrcode
from PIL import Image, ImageEnhance, ImageFilter
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas

ROOT = Path(__file__).parent
IBAN = "AT61 1904 3002 3457 3201"  # Published fictional example, not a payment instruction.
PAYLOAD = "BCD\n002\n1\nSCT\n\nExample\nAT611904300234573201\nEUR15.00\n\n\nTEST-001"


def invoice(c):
    c.setFont("Helvetica-Bold", 18)
    c.drawString(40, 760, "SYNTHETIC INVOICE - DO NOT PAY")
    c.setFont("Helvetica", 12)
    for y, text in [
        (730, "Rechnung Nr. TEST-001"),
        (705, "Example"),
        (680, "Rechnungsbetrag EUR 999,00"),
    ]:
        c.drawString(40, y, text)


def slip(c, qr=False, blank=False):
    c.setFillColorRGB(1, 0.93, 0.88)
    c.rect(30, 180, 535, 350, fill=1, stroke=1)
    c.setFillColorRGB(0, 0, 0)
    c.setFont("Helvetica-Bold", 18)
    c.drawString(45, 500, "Zahlungsanweisung")
    c.setFont("Helvetica", 11)
    c.drawString(45, 475, "SYNTHETISCH - NICHT BEZAHLEN")
    rows = [
        ("Empfaenger", "Example"),
        ("IBAN", IBAN),
        ("Betrag", "" if blank else "12,30"),
        ("Waehrung", "EUR"),
        ("Zahlungsreferenz", "TEST-001"),
    ]
    for n, (label, value) in enumerate(rows):
        y = 440 - n * 42
        c.drawString(45, y, label + ": " + value)
        c.line(45, y - 12, 350, y - 12)
    if qr:
        image = qrcode.make(PAYLOAD)
        c.drawImage(ImageReader(image.get_image()), 395, 330, 145, 145)
    c.drawString(45, 205, "Unterschrift: ______________________")


def pdf(name, kind, qr=False, blank=False):
    c = canvas.Canvas(str(ROOT / name), pagesize=(595, 842), invariant=True)
    if kind == "attached":
        invoice(c)
        c.showPage()
    if kind == "ordinary":
        invoice(c)
    else:
        slip(c, qr, blank)
    c.save()


pdf("standalone.pdf", "standalone", blank=True)
pdf("no-qr.pdf", "standalone")
pdf("attached.pdf", "attached")
pdf("conflict.pdf", "attached", qr=True)
pdf("ordinary.pdf", "ordinary")
qrcode.make(PAYLOAD).save(ROOT / "epc-qr.png")
with tempfile.TemporaryDirectory() as tmp:
    subprocess.run(
        [
            "pdftoppm",
            "-singlefile",
            "-scale-to",
            "1600",
            "-png",
            str(ROOT / "no-qr.pdf"),
            tmp + "/page",
        ],
        check=True,
    )
    image = Image.open(tmp + "/page.png").convert("RGB")
    for name, img in [
        ("scan.pdf", image),
        ("rotated.pdf", image.rotate(90, expand=True)),
        (
            "poor-scan.pdf",
            ImageEnhance.Contrast(image.resize((595, 842)))
            .enhance(0.5)
            .filter(ImageFilter.GaussianBlur(0.6)),
        ),
    ]:
        img.save(ROOT / name, "PDF", resolution=150)
manifest = {
    "provenance": "Generated fictional examples, never real invoices. Blank reference/currency states are additionally covered in normalized-response tests.",
    "cases": [
        {"file": "standalone.pdf", "classification": "standalone_slip", "page": 1, "amount": None},
        {"file": "no-qr.pdf", "classification": "standalone_slip", "page": 1, "amount": "12.30"},
        {"file": "attached.pdf", "classification": "attached_slip", "page": 2, "amount": "12.30"},
        {
            "file": "conflict.pdf",
            "classification": "attached_slip",
            "page": 2,
            "amount": "12.30",
            "qr_amount": "15.00",
        },
        {"file": "ordinary.pdf", "classification": "ordinary_invoice", "instructions": 0},
        {"file": "scan.pdf", "classification": "standalone_slip", "page": 1},
        {"file": "rotated.pdf", "classification": "standalone_slip", "page": 1},
        {"file": "poor-scan.pdf", "classification": "standalone_slip", "page": 1},
    ],
}
(ROOT / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
