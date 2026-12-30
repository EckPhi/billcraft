# Mistral OCR 4.1 pilot

**Decision for issue [#6](https://github.com/EckPhi/billcraft/issues/6)** — Defer broader hosted
rollout pending a paired run on an approved representative corpus and account verification.
The local synthetic baseline is recorded below. A live single-invoice payment smoke test
confirmed the existing Mistral EU route after correcting the account spending limit. The
invoice was classified as ordinary. That run used the earlier payment-only schema, and
the paired accuracy, latency and billed cost of the new schema are still unmeasured.

## Reproduce the baseline

Install Poppler and Tesseract with German and English data. Run from the repository root.
Use a fresh output path for each run.

```sh
pilot_dir=$(mktemp -d)
BC_OCR_PILOT_MANIFEST=tests/fixtures/payment-slips/pilot-manifest.json \
BC_OCR_PILOT_OUTPUT="$pilot_dir/results.json" \
BC_OCR_LANGUAGES=deu+eng \
cargo test --no-default-features payment::benchmark::run_corpus -- --ignored --nocapture
python3 scripts/score_ocr_pilot.py "$pilot_dir/results.json" > "$pilot_dir/scores.json"
```

The manifest pins 14 synthetic inputs by SHA-256. It includes a German native invoice and
slips, an English scan, mixed native and raster pages, rotated and degraded scans, PNG image
intake, standalone and attached slips, a blank amount, and matching and conflicting payment
codes, plus an ordinary invoice with two printed bank accounts. The two QR-only images have
no reference prose. The new matching-slip PDF uses a
fictional payment payload and can be regenerated with the fixture generator.

The runner exercises the existing local all-page OCR extractor and the separate Inbox
metadata parser. It also runs the shared conservative text-to-fields rules over local
OCR as a diagnostic comparator. It reads Mistral Markdown and annotations from a single
pinned synchronous EU request per input when live mode is enabled. Both arms use the app's
PDF conversion for image input. The independent QR score compares locally decoded bytes
and their page with the expected results. Successful hosted analyses also report an
assisted score after retrying local decoding within OCR-provided regions, using the same
retry as the app. Assisted retry latency is reported separately from hosted OCR latency.
Hosted printed/QR comparisons use the results after the retry.

The report includes page-aligned CER and WER, field outcomes, printed-slip detection,
page and region evidence, classification, latency, failures, and estimated API cost
alongside returned usage. Field accuracy compares explicitly normalized values and
distinguishes known blank slip amounts from missing evidence. The slip metric matches on
page and occurrence, so annotate the expected order when including multiple slips on one
page. Ordinary invoice payment fields have their own results, with accounts matched by page
and expected IBAN when one is labeled. Inspect page evidence on a sample of correct and
failed predictions against the
original document. The results omit raw OCR text, bank values, and QR bytes.

## Recorded local result

One pass on macOS with Poppler 26.11.0 and Tesseract 5.5.5, using `deu+eng`.

| Metric | Local synthetic result |
| --- | ---: |
| Document classifications correct | 13 / 14 |
| Page character / word error rates | 7.23% / 6.27% |
| Correct populated invoice fields | 12 / 31 |
| Correct populated slip fields | 33 / 39 |
| Detected ordinary invoice payment accounts | 0 / 2 |
| Correct populated ordinary invoice payment fields | 0 / 6 |
| Blank printed amount preserved | 1 / 1 |
| Printed-slip precision / recall | 7 / 7 (100%) / 7 / 8 (87.5%) |
| Page evidence coverage, invoice / slip fields including known blank | 38.7% / 85.0% |
| Region evidence coverage | 0% |
| Local OCR latency p50 / p95 | 44 / 1,152 ms |
| Independent QR exact-byte recovery | 4 / 4 |

The rotated raster slip was classified as uncertain. Its text had 87.3% character error
and 100% word error. The English scan had 0% measured text error, while the unlabeled vendor
name still escaped the label rules. The two attached QR cases reported one printed/QR amount
agreement and one conflict. The local rules withheld both accounts on the two-account invoice
because the page-level parser could not safely group their fields. Local results incur zero provider API charges. The table excludes
image conversion and QR timing from local OCR latency, and does not estimate local CPU cost.
These numbers describe a convenience sample and a single run.

### Local OCR plugin

The local result now comes from the included Local OCR plugin. One pass on Linux with the same 14 documents found
the same slips and values as the label rules before it on the same computer: 13 of 14 classifications, 7 of 8 printed
slips without a false one, 32 of 39 filled slip fields, 10 of 31 filled invoice fields, and no wrong value. It also
found both accounts on the invoice with two accounts. The rotated slip was missed again. The two other missing slip
fields are the currency and the payee on the poor scan. Every value it found now has its region on the page.
A PDF with text took 13 to 37 ms and a scan 0.9 to 1.8 s, with a debug build.

Local OCR is off by default, because these documents are synthetic, few and simple.

## Run the paired EU pilot

For synthetic uploads, add `BC_OCR_PILOT_LIVE=synthetic` and
`BC_OCR_PILOT_PAGE_BUDGET=18` to the command above and provide
`BC_MISTRAL_PILOT_KEY` through the process environment. The runner never reads a production
key as a fallback. It rejects a corpus above the specified total page budget before making
requests. For representative invoices, keep an approved manifest and its PDFs outside Git,
mark its `kind` as `approved`, and set the live mode to `approved`. The invoice selected for
the smoke test is outside the checked-in corpus.

Freeze transcripts, normalized fields and expected payment sources before the held-out run.
Include approved anonymized German and English examples across render types and vendors.
Where authorized to use real documents instead, keep originals and raw responses in the
approved local test environment. Keep private manifest case IDs anonymous. Use USD
$0.005 per submitted page as the annotated list-price estimate. Check returned usage and
reconcile charges in the provider account, including failures and retries. The plain-OCR
list price is $0.004 per page. [Mistral OCR 4.1 pricing](https://docs.mistral.ai/models/ocr-4-1)

## Compare the detailed invoice template

The optional detailed schema adds due date, payment terms, PO number, project, recipient
details, item rows, a multi-rate tax breakdown, currency, totals, and multiple printed
payment accounts. It uses nullable evidence-bearing values and normalizes printed numbers
as decimal strings. Ambiguous number formatting and unsupported or cross-row quotes are
excluded from scoring as predictions. Production Mistral OCR uses the detailed invoice
annotation schema by default, alongside the payment-slip and transfer annotations. You can
select a subset of invoice fields in the organization’s recognition settings. The benchmark
still compares its pinned standard and detailed requests on the same corpus.

Use the same frozen manifest for both arms. The detailed corpus includes a sample with two
tax rates and two accounts, an English scan, and a German mixed-page invoice. The local
baseline projects fields it already recognizes into the same scoring contract. Hosted runs
use the same standard fields and slip scoring in both requests, so the comparison shows
whether the more detailed request changes existing accuracy or latency.

```sh
pilot_dir=$(mktemp -d)
for template in standard detailed; do
  BC_OCR_PILOT_TEMPLATE="$template" \
  BC_OCR_PILOT_MANIFEST=tests/fixtures/payment-slips/detailed-pilot-manifest.json \
  BC_OCR_PILOT_OUTPUT="$pilot_dir/$template.json" \
  BC_OCR_LANGUAGES=deu+eng \
  cargo test --no-default-features payment::benchmark::run_corpus -- --ignored --nocapture
done
python3 scripts/score_ocr_pilot.py "$pilot_dir/standard.json" --compare "$pilot_dir/detailed.json"
```

For the authorized hosted comparison, provide the dedicated pilot key and set
`BC_OCR_PILOT_LIVE=synthetic` and `BC_OCR_PILOT_PAGE_BUDGET=4` before running the loop.
Each arm submits four pages once using the same EU endpoint. The comparison rejects reports
from different manifest hashes or hosted modes. The per-section summary separates correct,
incorrect, missing, and unexpected values and reports source page coverage and accuracy where
ground truth is labeled. Manifest keys for lists use reading order, such as
`items.0.unit_price`. A `null` manifest entry checks that the field is absent. Omitted entries
are unscored and predictions for those entries are counted separately.

## Account and review gates

- The runner sends inline PDFs to `https://api.eu.mistral.ai/v1/ocr` with
  `mistral-ocr-4-1` and disables redirects. Confirm the EU route, organization,
  retention terms and relevant subprocessors for the planned deployment.
  [Regional inference](https://docs.mistral.ai/inference/regional-inference) ·
  [Data Processing Addendum](https://legal.mistral.ai/terms/data-processing-addendum/)
- The stateless OCR endpoint is ZDR-eligible for supported pay-as-you-go accounts.
  Confirm activation for the intended organization. The general API policy describes a
  rolling 30-day abuse-monitoring retention period subject to exceptions. The pilot uses
  inline data and avoids Files API storage and stateful batch uploads.
  [ZDR coverage](https://docs.mistral.ai/admin/monitor-comply/zero-data-retention) ·
  [Privacy policy](https://legal.mistral.ai/terms/privacy-policy/)
- Verify the separate API training control, the BillCraft organization-to-Mistral workspace
  mapping and a dedicated environment-variable credential for each organization being
  evaluated. Review organization, workspace, and key spending limits before the run.
  [Training controls](https://help.mistral.ai/en/articles/455207-can-i-opt-out-of-my-input-or-output-data-being-used-for-training) ·
  [Workspace API keys](https://docs.mistral.ai/admin/identity-access/api-keys)
- Review the visible source page for each suggestion. Use region highlighting when a unique
  supported location is available. Preserve manual choices, inspect ambiguous accounts and
  printed/QR conflicts, and require explicit review before using payment values. When hosted
  OCR is unavailable, local Poppler/Tesseract, exact QR decoding and manual review remain
  available. Agree on minimum quality improvement, cost and latency thresholds before the
  hosted holdout and reassess the rollout decision after scoring it.
