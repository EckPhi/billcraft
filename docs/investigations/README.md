# Investigation branch policy

This work lives on `investigation/invoice-ocr`. It is research material and must not be merged
into development, main, or release branches. PR #7 is retained as a closed, unmerged record.

Use this branch as the base for child investigation and experiment branches. Their pull
requests must target `investigation/invoice-ocr`, keeping the reports, benchmark fixtures and
evaluation-only test hook together outside the release history.

Production implementation is a separate promotion step: create a fresh branch from the
development target, transfer only the reviewed implementation changes, and validate them there.
Do not merge a child investigation branch directly into development: that would also bring
this investigation's ancestor commits into release history. Reference these research documents
from production issues instead of copying the entire investigation into the product.

- [Invoice OCR findings and pending gates](invoice-ocr.md)
- [Measured local baseline](invoice-ocr-baseline.md)
- [Child issue drafts](invoice-ocr-follow-ups.md)
- [VIES supplier VAT pilot](vies-pilot.md)
- [Austrian supplier register enrichment](austrian-register-enrichment.md)
