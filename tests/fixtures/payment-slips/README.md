# Synthetic payment-slip fixtures

All PDFs are generated fictional examples, marked **do not pay**. The IBAN is a published
format/checksum example. They must never be treated as real payable instructions.

`manifest.json` records expected document classification, page and amount behavior.
`standalone.json` is a synthetic Mistral response for deterministic adapter/evidence tests,
not a captured hosted-provider result. `epc-qr.png` encodes EUR 15.00, deliberately conflicting
with the printed EUR 12.30 in `conflict.pdf` (whose invoice total is EUR 999.00).

The corpus covers standalone/blank forms, no QR, attached later-page forms, ordinary invoices,
raster scans, pixel rotation and degradation. The Rust suite renders the conflict PDF with
Poppler and independently decodes its QR pixels. Synthetic responses exercise model mapping;
these fixtures do not establish Mistral extraction accuracy.

The QR-specific fixtures add a rotated symbol, a low-contrast blurred JPEG, a damaged grid,
a Swiss QR symbol with the Swiss cross, and a native-text PDF with EPC, Swiss and unrelated
QR codes on the same page.

Regenerate with `python generate.py` from a temporary environment containing ReportLab,
Pillow, qrcode, and Segno 1.6.6; Poppler must be installed. The original generation used ReportLab 5.1.3,
Pillow 13.0.0 and qrcode 8.2. PDFs/PNGs are small and contain no customer data. Inspect the
rendered PDFs when updating the generator. Real-provider checks require a configured API key
and a separate approved anonymized corpus; no hosted requests are part of the test suite.
