# Invoice OCR evaluation

Investigation-only tools for [issue #3](../../docs/investigations/invoice-ocr.md). No service
accounts, remote inference, invoice imports, acceptance or exports are performed by these tools.

## Reproduce the local measurements

Run from the repository root. Install Poppler and Tesseract with `deu` and `eng` language data
(see `docs/tagging.md`). Preparation additionally uses Pillow 12.0.0, ReportLab 4.4.5 and pypdf
6.4.1. The scorer uses only the Python standard library. `uv` is optional environment tooling:

```sh
uv venv /tmp/billcraft-ocr-venv --python 3.12
uv pip install --python /tmp/billcraft-ocr-venv/bin/python pillow==12.0.0 reportlab==4.4.5 pypdf==6.4.1
/tmp/billcraft-ocr-venv/bin/python scripts/ocr_eval/prepare.py /tmp/billcraft-ocr-corpus --download
BC_OCR_EVAL_MANIFEST=/tmp/billcraft-ocr-corpus/manifest.json \
BC_OCR_EVAL_OUTPUT=/tmp/billcraft-ocr-corpus/results.json \
BC_OCR_LANGUAGES=deu+eng \
cargo test --no-default-features pdf_text::evaluation::measure_baseline -- --ignored --nocapture
python3 scripts/ocr_eval/score.py /tmp/billcraft-ocr-corpus/manifest.json /tmp/billcraft-ocr-corpus/results.json > /tmp/billcraft-ocr-corpus/scores.json
python3 -m unittest discover -s scripts/ocr_eval -p 'test_*.py'
```

The manual Rust test is ignored in the normal test suite. CI also runs all ignored browser
tests: selecting ignored tests alone must not opt in to corpus measurements. With neither
benchmark path configured it prints an explicit skip and produces no measurements; setting
only one path is an error before extraction. With both configured, it checks prepared PDF
hashes and requires both OCR languages; missing tools fail explicitly rather than producing a
misleading skipped score.
Defaults are the application's `Limits::default()`, not environment overrides for text limits.
It performs three repeats per case, separately times all-page text and first-page recognition,
and calls the actual application label parser with initially empty metadata. Read both the
completion status and accuracy: `extracted` does not mean correct text.

`--download` opts in to fetching three public documents from the URLs in the frozen manifest.
Without it, place the named source files in the output directory first. Downloads and
repository originals must match their recorded SHA-256. If a URL changes or vanishes, do not
silently replace it: review the sample and reference annotations, then version the corpus.
Derived PDF hashes depend on the preparation tool versions. Source images are wrapped in PDF;
90/180 rotations change raster pixels, degraded pages use 72 DPI/0.5 contrast/1-pixel blur,
and the mixed variant keeps its first native page and rasterizes subsequent pages at 150 DPI.
The degraded image's physical page size changes when wrapped at 150 DPI; this is a combined
degradation challenge, not an isolated DPI ablation.

Keep originals, prepared PDFs and full responses outside Git. Public availability is not a
redistribution license. The checked-in result file contains scores, hashes and timing data,
not the downloaded documents or their full OCR text. Delete the temporary directory when no
longer needed. Download authorization here does not provision or authorize paid inference.

## References and scoring

`tests/fixtures/ocr-eval/manifest.json` is the frozen source manifest and manually checked
reference. `prepare.py` adds absolute PDF paths and derived hashes in a local manifest.
`baseline.rs` writes one raw result per case/repeat. `score.py` compares normalized references
with those results; wrong fields count as FP and FN, known absence is `null`, and fields listed
in `unscorable` are excluded. CER/WER use NFC and collapsed whitespace, preserving case,
punctuation and digits. Numeric `text_probes` are diagnostic substring checks only; finding
an amount somewhere in text is not correct structured field extraction.

The synthetic references cover full text. Public samples have no full-text reference, so their
CER/WER is explicitly null. They test abstention on placeholders/cropped fields and a few
visually verified values. Do not rank providers on aggregate scores without per-language,
per-layout denominators and a representative holdout. Only five core metadata fields are
scored; future external runners must add separately verified VAT/line-item/evidence scoring.

Provider runners remain future work requiring approved access, spend and retention/location
settings. They should preserve sanitized raw outputs, pinned versions, request IDs, billable
units and elapsed upload/queue/poll/retry time outside Git, then emit the same normalized field
names for comparison. No hosted results are included or implied by this baseline.

## CI regression record

2026-12-15: Ubuntu's browser step selects all ignored tests, including the manual benchmark.
The original benchmark required its environment variables unconditionally, which failed CI.
Invariant: corpus extraction requires both manifest and output paths; broad ignored-test
selection with neither path performs no extraction and writes no results. Three configuration
regressions cover absent, partial and complete settings without mutating process environment.
No project `SPEC.md` exists; this record keeps the backprop invariant with the evaluation tools.
