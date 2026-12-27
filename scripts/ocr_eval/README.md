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

## Supervised seller matching on PDFs

Use `vendor_pdf_eval.py` to score seller claims from structured extractors against a locally
held, approved corpus. The scorer uses the application baseline's paginated OCR records
above to verify source quotes and compares the existing seller ranker with the intake
name/domain baseline. It runs locally and expects structured predictions prepared separately
by the extractor or a reviewer. Annotations in the manifest are for scoring only.

### Freeze inputs before tuning

- Group PDFs by seller and layout family before splitting development and holdout. Keep
  variants of the same original in one split. With #6, verify page-level roles and seller
  values against approved German and English PDFs. With #2, use the attachment that would
  have been imported and record the intake name/domain as baseline context.
- Include native PDFs, scans and mixed pages, known and new sellers, lookalikes, shared or
  corrupted IDs, multiple legal entities under one brand, address/name changes, branches and
  marketplace/portal confusion. Record the scenario labels and independently check the expected
  decisions against the organization-scoped catalog.
- Freeze a private JSON manifest with SHA-256 and retain its digest independently. Keep PDFs,
  filenames, catalog snapshots, OCR results and predictions outside Git. Review aggregate
  counts for disclosure before sharing them.

The manifest uses the existing vendor fixtures' `catalog` mapping and `gold` / `intake` shapes.
Each case has `id`, `org`, `language`, `scenario`, `pdf` (absolute path for the Rust baseline),
`sha256` (PDF bytes), `page_count`, `intake`, `gold`, `fields`, and `observations`.
Provide all six seller `fields`, each with a state of `present`, `missing`, `unreadable`,
`unsupported` or `conflict`, and a `raw` value when present. Gold actions are `link` (with a
vendor `id` in the case organization’s catalog), `create` and `review`.

Both gold and predicted observations have the same shape. Use 1-based PDF page indices
and quote enough context to identify a unique occurrence on the page. For a printed company
register, `raw` contains the printed number and prefix (for example `HRB 00100`) and `quote`
also includes the issuing court or register (for example `Amtsgericht Bremen, HRB 00100`).
The scorer derives the exact-match key independently. The supported printed forms are
Bremen HRB with an explicit court and Austrian FN with an explicit Firmenbuch reference.
Other printed formats remain unsupported for exact matching and can still be scored for
party attribution.

```json
{"role":"seller","field":"legal_name","raw":"Example GmbH","page":2,"quote":"Seller: Example GmbH"}
```

Allowed roles are `seller`, `buyer`, `marketplace`, `payment_recipient` and `portal`.
A prediction file has top-level `manifest_sha256`, `measurements_sha256` (digest of the OCR
results JSON bytes), `extractor` (name and version), `repeat` and `cases`. Each prediction case
has `id`, `sha256`, `observations`, and optionally a `field_states` map for explicitly
unreadable or unsupported fields without a usable observation. Use an empty observations
array when the extractor ran and returned no claims. Omitted cases, repeated IDs and changed
digests fail the run.

```sh
python3 scripts/ocr_eval/vendor_pdf_eval.py /private/path/holdout.json \
  /private/path/predictions.json /private/path/ocr-results.json \
  --manifest-sha256 "$FROZEN_MANIFEST_DIGEST"
```

Use `--repeat 1` or `--repeat 2` to select a different measurement with its corresponding
prediction file. The report includes full, language, scenario, and language-by-scenario
denominators. Use `--case-details` for local diagnosis. A correct role requires agreement
on the role, field, page and location of the normalized raw value. A shorter quote around the
same value can score when both excerpts locate a unique occurrence. Repeated values need
enough context to disambiguate them. A quote located on the stated OCR page establishes
textual traceability, which the report counts independently of attribution and ambiguity.
Calculate precision with `*_correct / *_predicted` and recall with `*_correct / *_expected`.
Incomplete or empty text cannot support a create recommendation or establish a field's
absence. Unsupported or ambiguous anchors
and conflicting role assignments involving a seller cause review.

Check the provisional gates in the vendor investigation and include raw counts alongside
percentages. The report tracks the top-three denominator for complete extractions with
usable text (`readable_expected_links`). It counts textless runs separately from incomplete page
coverage and remain in the full-set denominator.
Literal anchors can miss legitimate reformattings and cannot establish the validity of
registry claims. Region-only anchoring, live registry calls and hosted OCR invocation are
outside this runner. The existing replay continues to test the simulated registry outcomes.

## VIES supplier VAT replay

Run the standard-library replay from the research checkout:

```sh
python3 scripts/ocr_eval/vies_pilot.py tests/fixtures/vies-pilot/replay.json --summary
python3 -m unittest discover -s scripts/ocr_eval -p 'test_*.py'
```

The summary shows upstream lookup counts and invoice decisions by country. Invoice decisions
include cached and deferred results, with freshness counted independently. Omit `--summary`
to see per-case invoice evidence, status, timestamp and synthetic reference.
The runner accepts #12-style labelled transcripts or prevalidated seller observations with a
page and source excerpt. Use the #12 PDF evaluation path to verify seller roles and excerpts
before preparing observations from a representative corpus. The replay has no network
transport and is intended for synthetic fixtures only. See the [pilot report](../../docs/investigations/vies-pilot.md)
for official test results, country coverage and approval gates.

## VIES manual probe

Check that the official test service still answers as documented. This sends only synthetic values:

```sh
python3 scripts/ocr_eval/vies_probe.py --country AT --country DE
```

A live run sends real VAT numbers to the European Commission. Get approval for each supplier and
confirm the terms first. Keep the approved list and the ledger outside the repository, because both
contain VAT numbers.

```json
{
  "requester": "ATU00000000",
  "suppliers": [{"vat_id": "ATU00000001", "legal_name": "Example GmbH"}]
}
```

```sh
python3 scripts/ocr_eval/vies_probe.py --live /path/outside/repo/approved.json --ledger /path/outside/repo/ledger.json
```

`requester`, `legal_name`, `street`, `postal_code`, `city` and `company_type` are optional and are sent when present.
The probe accepts up to ten suppliers, sends one request at a time, tries each number once in 24 hours
and stops when the service refuses access. A second run with the same ledger is refused while one is
active. The ten-second timeout applies to each network step, not to the whole request. It prints counts and latency per country, without names,
VAT numbers or request references.
