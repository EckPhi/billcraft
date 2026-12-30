"""Synthetic, non-payable test forms; never customer documents. Regenerate in a temporary venv.
Dependencies: reportlab, pillow, qrcode, segno. Poppler required for raster variants.
"""

import json
import subprocess
import tempfile
from pathlib import Path

import qrcode
import segno
from PIL import Image, ImageDraw, ImageEnhance, ImageFilter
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


def slip(c, qr=False, blank=False, payload=PAYLOAD):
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
        image = qrcode.make(payload)
        c.drawImage(ImageReader(image.get_image()), 395, 330, 145, 145)
    c.drawString(45, 205, "Unterschrift: ______________________")


def pdf(name, kind, qr=False, blank=False, payload=PAYLOAD):
    c = canvas.Canvas(str(ROOT / name), pagesize=(595, 842), invariant=True)
    if kind == "attached":
        invoice(c)
        c.showPage()
    if kind == "ordinary":
        invoice(c)
    else:
        slip(c, qr, blank, payload)
    c.save()


pdf("standalone.pdf", "standalone", blank=True)
pdf("no-qr.pdf", "standalone")
pdf("attached.pdf", "attached")
pdf("conflict.pdf", "attached", qr=True)
pdf("matched.pdf", "attached", qr=True, payload=PAYLOAD.replace("EUR15.00", "EUR12.30"))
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
    # A printed invoice with a scanned slip on the same page.
    scale = image.width / 595
    scanned = image.crop([round(edge * scale) for edge in (30, 312, 565, 662)])
    c = canvas.Canvas(str(ROOT / "mixed.pdf"), pagesize=(595, 842), invariant=True)
    invoice(c)
    c.drawImage(ImageReader(scanned), 30, 180, 535, 350)
    c.save()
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

SWISS = "\n".join(
    ["SPC", "0200", "1", "CH4431999123000889012", "S", "Example AG",
     "Teststrasse", "1", "3000", "Bern", "CH"]
    + [""] * 7
    + ["", "CHF"]
    + [""] * 7
    + ["QRR", "210000000003139471430009017", "", "EPD"]
)
swiss_qr = qrcode.make(SWISS, error_correction=qrcode.constants.ERROR_CORRECT_M)
swiss_image = swiss_qr.get_image().convert("RGB")
# The Swiss QR-bill adds a small Swiss cross at the center of the symbol.
draw = ImageDraw.Draw(swiss_image)
cx, cy = swiss_image.width // 2, swiss_image.height // 2
r = swiss_image.width // 18
draw.rectangle((cx-r, cy-r, cx+r, cy+r), fill="white")
draw.rectangle((cx-r+2, cy-r+2, cx+r-2, cy+r-2), fill="black")
draw.rectangle((cx-r//2, cy-2, cx+r//2, cy+2), fill="white")
draw.rectangle((cx-2, cy-r//2, cx+2, cy+r//2), fill="white")
swiss_image.save(ROOT / "swiss-qr.png")
epc_image = Image.open(ROOT / "epc-qr.png").convert("L")
epc_image.rotate(90, expand=True).save(ROOT / "qr-rotated.png")
degraded = ImageEnhance.Contrast(epc_image.resize((180, 180))).enhance(0.35)
degraded = degraded.filter(ImageFilter.GaussianBlur(0.8))
degraded.save(ROOT / "qr-degraded.jpg", quality=48)
damaged = epc_image.copy()
ImageDraw.Draw(damaged).rectangle((130, 130, 320, 320), fill=255)
damaged.save(ROOT / "qr-unreadable.png")
c = canvas.Canvas(str(ROOT / "qr-multiple.pdf"), pagesize=(595, 842), invariant=True)
invoice(c)
for x, image in [(35, epc_image), (220, swiss_image),
                 (405, qrcode.make("https://example.invalid/invoice").get_image())]:
    c.drawImage(ImageReader(image), x, 330, 155, 155)
c.save()

# Detailed pilot case. These bank identifiers are public examples and this invoice is non-payable.
c = canvas.Canvas(str(ROOT / "detailed-invoice.pdf"), pagesize=(595, 842), invariant=True)
c.setFont("Helvetica", 11)
for index, text in enumerate([
    "SYNTHETIC INVOICE - DO NOT PAY",
    "Supplier: Example GmbH",
    "Supplier address: 1 Example Street, Linz",
    "Supplier email: sales@example.invalid",
    "VAT ID: ATU12345678",
    "Bill to: Sample Works Ltd.",
    "Attention: Accounts Team",
    "Billing address: 8 Fictional Road, Vienna",
    "Invoice number: 000042",
    "Invoice date: 2026-12-01",
    "Due date: 2026-12-15",
    "Project: North",
    "PO number: PO-07",
    "Payment terms: Within 14 days",
    "Item | Quantity | Unit price | Net amount | VAT rate | VAT amount",
    "Paper | 2 | EUR 12.50 | EUR 25.00 | 20% | EUR 5.00",
    "Notebook | 1 | EUR 10.00 | EUR 10.00 | 10% | EUR 1.00",
    "VAT rate | Taxable base | VAT amount",
    "20% | EUR 25.00 | EUR 5.00",
    "10% | EUR 10.00 | EUR 1.00",
    "Subtotal: EUR 35.00",
    "Invoice total: EUR 41.00",
    "Outstanding balance: EUR 40.00",
    "Payment method: Bank transfer",
    "Bank name: Example Bank A",
    "IBAN: AT61 1904 3002 3457 3201",
    "BIC: BKAUATWW",
    "Payment reference: EXAMPLE-A",
    "Alternative bank name: Example Bank B",
    "IBAN: DE89 3704 0044 0532 0130 00",
    "BIC: COBADEFF",
    "Payment reference: EXAMPLE-B",
]):
    c.drawString(40, 775 - index * 19, text)
c.save()


# Only the first symbol is retained. Its bytes are a valid-looking EPC prefix
# through the test IBAN, but the code declares it is part of a larger message.
prefix = f"BCD\n002\n1\nSCT\n\nExample\n{IBAN.replace(' ', '')}"
suffix = "\nEUR15.00\n\n\nTEST-001".ljust(len(prefix), "X")
segno.make_sequence(prefix + suffix, symbol_count=2, mode="byte")[0].save(
    ROOT / "qr-structured-append.png", scale=8
)
