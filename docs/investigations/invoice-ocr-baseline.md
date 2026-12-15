# Measured local OCR baseline

Measured 2026-12-15 on macOS 27.2 arm64, Poppler 26.11.0, Tesseract 5.5.5,
`deu+eng`, application limits unchanged. Three serial repeats per case; milliseconds below are
medians. Full [run metadata and scores](../../tests/fixtures/ocr-eval/baseline-scores.json)
include all 33 measurements and prepared input hashes. These are local-only results.

| Case | Background text ms | Scan intake ms | CER / WER | Core fields correct / present | Correct gross token in text |
| --- | ---: | ---: | --- | ---: | --- |
| text-3-pages | 34 | 22 | 0.0% / 0.0% | 3 / 5 | not checked |
| scan-2-pages | 1525 | 505 | 0.0% / 0.0% | 3 / 5 | not checked |
| mixed | 747 | 23 | 0.0% / 0.0% | 3 / 5 | not checked |
| english-scan | 835 | 520 | 0.0% / 0.0% | 4 / 5 | not checked |
| amazon-public | 55 | 27 | not scored | 0 / 2 | yes |
| bauhaus-public | 1353 | 966 | not scored | 0 / 1 | no |
| hornbach-public | 4297 | 2599 | not scored | 0 / 2 | yes |
| amazon-rotate90 | 2992 | 1180 | not scored | 0 / 2 | no |
| amazon-rotate180 | 2812 | 1102 | not scored | 0 / 2 | no |
| amazon-poor | 2874 | 1417 | not scored | 0 / 2 | no |
| amazon-mixed | 1189 | 44 | not scored | 0 / 2 | yes |

## Findings and interpretation

- All 33 all-page runs returned `extracted` with zero unread pages. Synthetic text had zero
  normalized character/word errors in all repeats. This establishes four fixture results, not
  a general OCR accuracy claim.
- On the four synthetic fixtures, first-page field recovery was **13/20 (65%)**, with no wrong
  returned values. Vendor was missing on all four; the German invoice number was missing on
  all three. The parser needs recognized colon labels, while these fixtures put the supplier
  in a heading and use `Rechnung Nr.`. This is a semantic/parser limitation despite clean text.
- On the three distinct public examples, recovery was **0/5 present core fields**. The four
  Amazon variants also yielded no fields. Across all cases there were no false-positive field
  values; near-total abstention on public samples makes that uninformative about usefulness.
- The native and mixed Amazon PDFs contained the exact gross-total token, but the scan parser
  still recovered neither amount nor currency. The rotated/degraded variants lacked that
  token despite `extracted` status. This is diagnostic substring evidence, not public CER/WER.
- Bauhaus OCR was largely garbled and missed the visually readable total. Upscaling a
  120-pixel-wide source does not restore lost detail. Mark other tiny fields unscorable.
- Hornbach text retained the total token and tax table, but the label parser returned no core
  fields. Vendor/date/receipt ID must remain absent because the header is cropped. Distinguish
  gross total **7.10** from cash **221.00**, change **-213.90**, net **5.97**, and VAT **1.13**.
- No scan case recovered all five core fields. The benchmark does not exercise client-supplied
  metadata, human corrections, live Inbox operations or automatic exports.

## Per-field recovery on distinct sources

| Field | Four synthetic sources correct / present | Three public sources correct / present |
| --- | ---: | ---: |
| Vendor | 0 / 4 | not applicable: absent/placeholders or unscorable |
| Invoice number | 1 / 4 | not applicable: absent/placeholders or unscorable |
| Invoice date | 4 / 4 | not applicable: absent/placeholders or unscorable |
| Gross total | 4 / 4 | 0 / 3 |
| Currency | 4 / 4 | 0 / 2 |

Counts use one result per distinct source; the three repeats agreed on every scored output.
Synthetic field precision is 13/13 and recall 13/20. Public field precision is undefined
because no values were returned; recall is 0/5. These samples do not establish population
accuracy. Background extraction is text-only; it has no structured-field score.

## Timing and cost

- Background extraction, pooled across 33 calls: median **1353 ms**, nearest-rank p95 **4297 ms**. Total measured time **56.153 s**.
- First-page scan intake, pooled across 33 calls: median **520 ms**, nearest-rank p95 **2599 ms**. Total measured time **25.250 s**.

These p95 values mix very different document types and contain correlated repeats; they are
not service SLOs. Report per-case medians first. Paths run independently, so adding their times
models a scan needing both recognition and subsequent background reading, not a shared cache.
No hosted requests or fees occurred. For illustration only, 56.153 seconds of measured
background calls would cost $0.00156 at an assumed $0.10/host-hour; that hypothetical rate
excludes hardware idle time, electricity, storage and review labor. Do not extrapolate it to
a GPU VLM or a production corpus.

## Boundaries of this evidence

Seven sources are not a representative 30–50-invoice corpus. Synthetic German fixtures share
one layout; the public sample is German-only and old, Amazon is a template rather than a
completed invoice, and the same Amazon document supplies four fault variants. Full-text
public CER/WER, VAT/line-item accuracy, field-evidence correctness, uncertainty calibration,
remote failure handling and hosted/local-VLM performance are **not measured**. Their pending
gates are explicit in [the investigation](invoice-ocr.md#coordination-and-remaining-acceptance-gates).

Originals and raw responses remain outside Git. To inspect the failures, reproduce the run
using [the evaluation guide](../../scripts/ocr_eval/README.md); the result file contains the
full local text and metadata predictions. The versioned manifest records source URLs and
checksums so a changed internet sample cannot silently alter the result.
