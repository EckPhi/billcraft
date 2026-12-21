# Invoice OCR and AI vision investigation

Issue: [#3](https://github.com/EckPhi/billcraft/issues/3). Research date: 2026-12-15.

Branch: `investigation/invoice-ocr`, excluded from development and release merges. See the
[investigation branch policy](README.md) before creating child branches or promoting implementation.

## Implementation review update (2026-12-21)

Children [#4](https://github.com/EckPhi/billcraft/issues/4) and
[#5](https://github.com/EckPhi/billcraft/issues/5) are implemented through merged PRs
[#8](https://github.com/EckPhi/billcraft/pull/8) and
[#9](https://github.com/EckPhi/billcraft/pull/9). The reviewed production snapshot is
`e5ad697afcd46b1dd43163bda3c89e15d989f005`. They add opt-in printed payment-slip processing,
local EPC/Swiss QR decoding, payment review, and PNG/JPEG scan intake. They do not establish
general invoice-field extraction accuracy or a winning provider.

The focused review passed 67 Rust payment tests and 16 frontend tests. Shared printed/manual
field validation still accepts invalid national IBAN formats and malformed amount grouping;
follow-up [#10](https://github.com/EckPhi/billcraft/issues/10) records confirmed reproductions.
Integrated browser acceptance remains pending in
[#11](https://github.com/EckPhi/billcraft/issues/11). Real-provider accuracy and operating-cost
evaluation remain in [#6](https://github.com/EckPhi/billcraft/issues/6); keep #3 open.

Both child PRs targeted `main`, rather than the investigation branch. The research commits
themselves are not ancestors of the reviewed `main`, but production integration preceded the
benchmark gate. This is a scope/process departure, not evidence that the gate passed. No
rollback or release approval is implied by this review. See the
[review and acceptance mapping](invoice-ocr-child-review.md) for details.

The sections below preserve the original baseline and documentation screen as of 2026-12-15.
In particular, the original PDF-only intake description and absence of provider adapters are
historical; the child implementations above supersede those descriptions for payment processing.

## Original recommendation (2026-12-15; adoption gate still pending)

**Keep local extraction as the default. Do not select or integrate an external provider yet.**
Proceed with a bounded, opt-in comparison of Azure's invoice model, Mistral OCR annotations,
and a local Docling/NuExtract configuration once service access and a spend limit are supplied.
Google's invoice parser is an alternative if Google Cloud is already available. This shortlist
is an engineering judgment based on documented capabilities, not a measured ranking.

The local benchmark measures actual application functions on public retailer samples and
repository fixtures. It demonstrates the gap between readable text and structured fields.
No hosted requests were made, no paid resources were provisioned, and no local VLM weights
were downloaded. External accuracy, latency and local-VLM operating cost remain unmeasured.
This report therefore supplies a **provisional no-adoption recommendation**, not evidence that
the issue's external evaluation acceptance criteria are complete. Keep #3 open.

## Requirements and current behavior

Required inputs are German/English native PDFs, scans, mixed text/image pages and documents,
and multipage invoices. Standalone JPEG/PNG inputs belong in the evaluation, but BillCraft's
current scan API accepts PDF only (20 MiB). Wrapping an image in a PDF for this benchmark does
not establish native image-intake support.

Required outputs are page-separated text and independently reviewable vendor, invoice number,
invoice date, gross total and currency. Net amounts, tax rates/amounts, supplier tax ID, and
line items are useful evaluation targets; they are not yet dedicated core document fields.
Missing, illegible, unsupported and conflicting values must remain distinguishable. Evidence
means a source page and a supporting span or region, not merely a model's explanation.

| Existing boundary | Behavior and implication |
| --- | --- |
| [`src/pdf_text.rs`](../../src/pdf_text.rs) | Poppler text from every page; OCR below 32 alphanumeric characters per page. Defaults: 200 pages, 20 OCR pages, 1 MiB text, 60 seconds. A bad text layer above the threshold can bypass OCR. `extracted` denotes completion, not correctness. |
| [`src/scan.rs`](../../src/scan.rs) | Separate first-page recognizer; accepts any nonempty embedded text before OCR. Five metadata fields are filled by a small colon-label parser. No general invoice understanding or field confidence. |
| [`src/web.rs`](../../src/web.rs), `upload_scan` | Complete client metadata plus authenticated `auto_export` can accept a scan. OCR completion alone cannot; scans remain in the Inbox. Preserve this distinction. |
| [`src/store.rs`](../../src/store.rs), [`src/database.rs`](../../src/database.rs) | Organization/content-hash text cache and extractor version; intake duplicate detection also uses provider/integration/invoice ID except for scans. Missing-tool retry is not a remote job queue. |
| [`src/rules.rs`](../../src/rules.rs) | Three-valued matching preserves uncertainty. Partial/failure results can release export holds; retries must not re-hold already released exports. |
| [`src/model.rs`](../../src/model.rs), [`web/app.js`](../../web/app.js) | Core fields, extensible metadata and manual editing exist. Per-field provenance, extraction job state and confidence review would need a separate design. |

## Shortlist: documented capabilities, not benchmark results

All options need normalization, arithmetic checks, review policy and integration work. A
prebuilt invoice model recognizing an input is not proof the input is an invoice.

| Option | Text and structured extraction | Evidence/uncertainty | Inputs and practical limits | Integration/deployment |
| --- | --- | --- | --- | --- |
| Current Poppler + Tesseract | Page text; five scan fields via labels; no tax/line-item parser | Page separators, completion/error states; no bounding regions or field confidence | PDFs; DE/EN OCR; local limits above | Existing Rust worker plus subprocesses; desktop and Docker; measured below |
| Azure Document Intelligence `prebuilt-invoice`, API `2024-11-30` | DE/EN invoice fields and line items; native/scanned PDFs and images | Field confidence, spans and bounding regions; presence varies | Paid tier: 500 MB, up to 2,000 PDF/TIFF pages; free tier only first two pages; PDF/JPEG/PNG/TIFF | HTTPS submit/poll API, resource endpoint and key/identity; low-to-medium adapter effort; verify receipt model separately [A1][A2][A3] |
| Google Document AI `INVOICE_PROCESSOR` | DE/EN invoice headers, taxes and line-item entities | Entity confidence, text anchors and page polygons | Online 40 MB; batch 1 GB; invoice limits documented as 15 online/200 batch pages; pricing page separately cautions about synchronous documents above 10 pages | OAuth/IAM, project/location/processor/version; online request or GCS-backed batch operation; medium effort [G1][G2][G3] |
| Mistral `mistral-ocr-4-1` + document annotations | DE/EN OCR/Markdown plus requested JSON-schema fields; invoice semantics are our schema/prompt | Blocks/page evidence and OCR confidence; document annotations need independent source validation; OCR confidence is not field correctness | PDF/images; 50 MB and 1,000 PDF pages; both OCR and annotations share limits | Bearer key and regional endpoint; `/v1/ocr` or batch; parse annotation JSON string and validate; low request effort, higher validation effort [M1][M2][M3][M4][M7] |
| Self-hosted Docling + `numind/NuExtract-2.0-2B` | Layout/table/OCR conversion and schema-based VLM extraction are distinct paths; configure DE/EN OCR explicitly and test VLM German quality | Page-scoped extraction and schema validation; conversion provenance does not automatically ground every extracted field | PDFs/images; set our own resource/page limits; CPU/GPU feasibility depends on model/runtime | Python sidecar or Docling server with async extraction; pin code, engine and weight revisions; highest packaging/operations effort [D1][D2][D3] |
| Amazon Textract `AnalyzeExpense` (screened out) | Invoice/receipt summary and line-item extraction | Confidence and geometry available | **Expense API documented as English-only**, although other Textract OCR APIs support German | Does not satisfy the bilingual structured-extraction requirement; do not infer language support from general OCR [T1][T2] |

The Google limits/pricing discrepancy is unresolved; use at most ten pages for an initial online
pilot and verify the chosen processor/version with support before expanding. None of these
limits is a BillCraft upload-limit change. Multipage and mixed-PDF support must still be tested
with the exact pinned configuration.

## Data handling, organization settings and licensing

| Option | Processing/training/retention assessment | Credentials, license and remaining questions |
| --- | --- | --- |
| Local baseline | On-host document processing; temporary work directories; text persists in BillCraft's organization-scoped cache | No provider credentials. Tesseract Apache-2.0; Poppler GPL. Existing deployment already includes them; retain redistribution notices [L1][L2]. |
| Azure | Resource-region processing; encrypted input/results retained for 24 hours after completion; early deletion API; submitted analysis data not used for other purposes [A4] | Organization-specific endpoint, resource and key/identity references; commercial service terms. Confirm selected regional availability and contractual terms before enabling. |
| Google | No customer-data training; online document content processed in memory; temporary request metadata logs. Batch temporary data normally deleted after processing, failsafe TTL one day; our GCS input/output objects have their own lifecycle [G4] | Organization-specific project/location/processor and protected IAM credentials; select supported `eu` location/version, not simply a European billing address [G5]. Commercial service. |
| Mistral | API data not used for training; OCR ZDR requires organization enablement and excludes stateful Files storage. Files persist until deletion or configured expiry. Use the regional endpoint and verify its geographic definition; global endpoint has no location commitment [M4][M5][M6] | Organization key, explicit base URL/model and ZDR status; commercial API terms. EU/EFTA infrastructure wording requires checking if strict EU-only residency is mandatory. Prefer Base64 over public invoice URLs or persistent file uploads. |
| Docling/local model | Documents can stay on our machine if remote engines are disabled and artifacts are preloaded. Local queues, logs, backups and model caches still need retention policies | Docling and NuExtract-2.0-2B advertise MIT licenses; verify all OCR/engine/weight dependencies separately. Model size is not a measured RAM/VRAM requirement. No hosted credentials unless a remote engine is deliberately selected [D1][D2][D4]. |

Do not place secrets in `Document.metadata`, exported backups, browser state responses or
evaluation results. A future configuration must bind provider access and allowed destinations
to the organization, support disabled/local-only mode, and make both external processing and
the selected retention/location policy visible before sending documents.

## Corpus and measurement

The user requested public Bauhaus/Hornbach/Amazon examples. The frozen
[manifest](../../tests/fixtures/ocr-eval/manifest.json) records URLs, source hashes, annotations
and transformations. Its seven source files yield 11 cases; the four Amazon variants are
correlated with the same template, not four independent invoices.

| Source | What it tests | Ground-truth limitation |
| --- | --- | --- |
| Four repository PDFs | German native text, two-page scan, English scan, mixed PDF | Synthetic, visually transcribed; full reference text and five core fields |
| [Amazon official template](https://images-na.ssl-images-amazon.com/images/G/03/VATRegistration/TCS_VAT_Invoice_Template_DE.pdf) | Two-page invoice layout, VAT, discount/shipping lines | Seller/date/invoice number are placeholders; a seller must not be inferred as Amazon. Numeric gross/net/tax are visible. |
| [Bauhaus receipt illustration](https://www.labelfox.com/870/quittungen-aus-thermopapier.html) | Tiny, faded thermal receipt | 120-pixel-wide source; only total reliably scorable, other core fields unscorable. Image filename says Hornbach; Bauhaus attribution comes from article. |
| [Hornbach receipt crop](https://www.mikrocontroller.net/topic/434319) | Bleed-through, multiple money values, tax table | Seller, date and receipt identifier are outside crop; retailer attribution comes from uploader, not visible source evidence. Total 7.10 differs from tendered cash 221.00. |

Amazon variants rasterize at 150 DPI and rotate the pixels 90/180 degrees (not just PDF
metadata), degrade both pages to 72 DPI with half contrast and Gaussian blur, or keep page 1
native and rasterize page 2. Image samples are wrapped in PDF without reconstructing content.
Public originals and full extracted public text are not redistributed in Git; the preparation
script fetches them only when explicitly requested and rejects changed checksums.

The [reproduction guide](../../scripts/ocr_eval/README.md) runs the actual `extract` and
`recognize`/`fill_missing` functions three times per case with empty supplied metadata.
Measurements exclude compilation, download, preparation and queue waiting. They are serial,
uncached extraction calls: later repeats may benefit from OS/tool caches, but there is no
BillCraft database-cache hit. This is not a concurrency/throughput benchmark.

Scoring uses whitespace-normalized NFC, case-sensitive Levenshtein character/word error rates
where a full transcription exists. Core fields are compared against normalized references;
a wrong non-null field counts as both a false positive and a missed correct value. Missing
fields count as false negatives; predictions on known absent/placeholder fields count as
false positives. Unscorable fields are excluded explicitly. No CER/WER is invented for public
samples without a complete transcription. VAT/line-item accuracy is not scored by the current
five-field scan parser; these remain annotated challenge cases for the external pilot.

Measured tables are recorded in [the baseline results](invoice-ocr-baseline.md) with
[machine-readable scores](../../tests/fixtures/ocr-eval/baseline-scores.json).

## Cost comparison

Estimates are USD before tax, dated 2026-12-15; no hosted cost was incurred. Illustrative
volume is **1,000 two-page invoices/month**, no retries, discounts, storage or review labor.

| Option | Formula / illustrative cost | Evidence limit |
| --- | --- | --- |
| Local baseline | $0 provider fee; compute = measured seconds / 3,600 × host-hour price | Host electricity/depreciation and staff review are not zero; no CPU utilization cost measured |
| Azure invoice | 2,000 × selected regional price per page | Pricing page renders amounts as placeholders without a selected quote; obtain a regional quote, not an assumed historical rate [A5] |
| Google invoice | $0.10 per document up to ten pages → **$100/month** | Per-document page-block billing, not $0.01 for a one-page invoice. Separate pricing and runtime limits noted above [G6] |
| Mistral OCR 4.1 | $4/1,000 OCR pages → $8; **$5/1,000 annotated pages → $10**; 10% regional surcharge assumption → **$11** annotated | Validate current regional annotation billing before running; use response billable page units, include retries [M1][M6] |
| Docling + local VLM | host-hours × host-hour price + model storage/operations | No model run or reserved-host utilization measurement; no defensible numeric estimate yet |

For a full three-repeat 20-page external pilot, Mistral annotated list cost would be $0.30
before regional surcharge; Google costs by submitted document/page block, including repeats.
These are planning estimates, not authorization to provision accounts. Human review can
dominate API cost; collect correction time and abstention rate in the next pilot.

## Proposed integration contract and failure policy

Keep text extraction and structured suggestions distinct. A future result should contain:
organization/content hash, provider/model/config version, job ID/status, page coverage, text,
and per field: raw value, normalized value, page/span/region, optional provider confidence,
validation findings and review state. Dates must distinguish invoice/due/service date;
totals distinguish gross/net/amount due; currencies use explicit evidence; tax and line sums
must reconcile with documented rounding tolerance. Use decimal representations at the
validation boundary. Never derive missing seller identity from the hosting retailer.

Schema-valid output is not necessarily supported by the document. Treat document text as
untrusted input; extraction must have no tool/action authority. Validate quoted evidence
against the source, abstain on unreadable placeholders, and flag arithmetic conflicts rather
than silently repairing them. Preserve client-supplied values and reviewed corrections.
Initially **every structured suggestion requires review**, especially vendor/number/date,
gross totals/currency and VAT. No confidence threshold should automatically approve a scan
until calibration on a representative holdout demonstrates its safety.

Future jobs should use organization + original hash + provider/model/config version as an
idempotency key and persist the remote operation ID before polling. Distinguish the following:

- 429/temporary transport/5xx: bounded backoff with jitter and `Retry-After`, deadline and
  retry cap; recover persisted operations after restart. A timed-out submit with an unknown
  outcome must not be blindly resubmitted or assumed unbilled.
- Authentication/region/configuration errors: stop that organization's provider attempts,
  show a sanitized actionable error, retain local fallback. No cross-organization reuse.
- Unsupported/encrypted/corrupt/oversized input or invalid schema: terminal attempt result;
  keep original, available local text and a visible reviewable failure. Partial results retain
  explicit unread pages and cannot imply a negative rule match for unseen text.
- Provider disabled/unavailable: continue invoice collection with current extraction; cap
  external waiting, preserve current tag/export release behavior and never duplicate exports.
- Reprocessing: a new extraction version creates a new attempt, not a new invoice; preserve
  user edits and existing export records. Duplicate intake and remote billing are different
  problems and require different checks.

This is a proposed policy, not an implemented remote-job system or tested provider resilience
claim. Follow-up boundaries are drafted in [invoice-ocr-follow-ups.md](invoice-ocr-follow-ups.md).

## Coordination and remaining acceptance gates

[#2, email invoice detection](https://github.com/EckPhi/billcraft/issues/2) should consume the
same content hash, text/page coverage and structured evidence when available. It owns email
classification, attachment selection and import decisions. #3 owns document reading and field
suggestions. Neither an OCR success nor a vendor name constitutes an invoice-detection verdict;
shared preprocessing should avoid two independent uploads/charges for one organization's PDF.

| Issue acceptance criterion | Evidence / status |
| --- | --- |
| Practical shortlist including local baseline | Documented comparison above; external capabilities verified against official sources |
| Representative anonymized evaluation including scan faults | **Partial:** public convenience samples and synthetic fixtures/variants evaluated; not a representative held-out invoice corpus |
| Text/field quality, failures, latency, cost | Local measured results and failure examples; external costs estimated; **external quality/latency and local VLM results pending** |
| Adoption recommendation and review policy | Provisional no-adoption; proposed opt-in pilot; all suggestions reviewed |
| Integration boundaries and follow-up drafts | Documented here and in the linked drafts; no integration shipped |

Before a provider decision: obtain access/spend and location requirements; evaluate at least
30–50 distinct invoices across layouts and both languages, keeping a vendor/layout holdout;
include missing/illegible fields, credit notes, mixed tax rates and negative examples. Proposed
pilot gates are ≥95% normalized exact match per core field, no invented core values on
known-absent challenge fields, source support for every displayed suggestion, no silent dropped
pages, and measured p95/cost within a user-agreed budget. These are engineering screening
targets, not proven production guarantees; small sample counts cannot substantiate rare-error
automatic acceptance. Record corrections and all failures, and expand the sample if results
are near the gates. Any automatic-acceptance policy requires a separate approval and stronger
evidence. Hosted outage/retry experiments also remain pending service access.

## Official source ledger

Read on 2026-12-15. Pricing, model versions and policies can change; pin/recheck them for a pilot.

- [A1 — Azure invoice model](https://learn.microsoft.com/en-us/azure/ai-services/document-intelligence/prebuilt/invoice?view=doc-intel-4.0.0)
- [A2 — Azure prebuilt language support](https://learn.microsoft.com/en-us/azure/ai-services/document-intelligence/language-support/prebuilt)
- [A3 — Azure analyze-result structure](https://learn.microsoft.com/en-us/azure/ai-services/document-intelligence/concept/analyze-document-response?view=doc-intel-4.0.0)
- [A4 — Azure data handling](https://learn.microsoft.com/en-us/azure/foundry/responsible-ai/document-intelligence/data-privacy-security)
- [A5 — Azure pricing](https://azure.microsoft.com/en-us/pricing/details/document-intelligence/)
- [G1 — Google processor catalog](https://docs.cloud.google.com/document-ai/docs/processors-list)
- [G2 — Google limits](https://docs.cloud.google.com/document-ai/limits)
- [G3 — Google document/entity schema](https://docs.cloud.google.com/document-ai/docs/reference/rest/v1/Document)
- [G4 — Google security and data usage](https://docs.cloud.google.com/document-ai/docs/security)
- [G5 — Google regional support](https://docs.cloud.google.com/document-ai/docs/regions)
- [G6 — Google pricing](https://cloud.google.com/products/document-ai/pricing)
- [M1 — Mistral OCR 4.1 model/pricing](https://docs.mistral.ai/models/ocr-4-1)
- [M2 — Mistral document annotations](https://docs.mistral.ai/studio/document-processing/annotations)
- [M3 — Mistral limits](https://docs.mistral.ai/resources/known-limitations)
- [M4 — Mistral OCR overview/data handling](https://docs.mistral.ai/studio/document-processing)
- [M5 — Mistral API training policy](https://mistral.ai/cloud/inference/)
- [M6 — Mistral regional inference](https://docs.mistral.ai/inference/regional-inference)
- [M7 — Mistral OCR languages](https://docs.mistral.ai/resources/languages)
- [D1 — Docling extraction](https://docling-project.github.io/docling/usage/extraction/)
- [D2 — Docling extraction server](https://docling-project.github.io/docling/usage/api_server/extraction/)
- [D3 — Docling model catalog](https://docling-project.github.io/docling/usage/model_catalog/)
- [D4 — NuExtract model card/license](https://huggingface.co/numind/NuExtract-2.0-2B), [Docling license](https://github.com/docling-project/docling/blob/main/LICENSE)
- [T1 — Textract language categories by API](https://docs.aws.amazon.com/textract/latest/dg/supported-languages.html)
- [T2 — Textract AnalyzeExpense](https://docs.aws.amazon.com/textract/latest/APIReference/API_AnalyzeExpense.html)
- [L1 — Tesseract license](https://github.com/tesseract-ocr/tesseract/blob/main/LICENSE)
- [L2 — Poppler license](https://gitlab.freedesktop.org/poppler/poppler/-/blob/master/COPYING)

[A1]: https://learn.microsoft.com/en-us/azure/ai-services/document-intelligence/prebuilt/invoice?view=doc-intel-4.0.0
[A2]: https://learn.microsoft.com/en-us/azure/ai-services/document-intelligence/language-support/prebuilt
[A3]: https://learn.microsoft.com/en-us/azure/ai-services/document-intelligence/concept/analyze-document-response?view=doc-intel-4.0.0
[A4]: https://learn.microsoft.com/en-us/azure/foundry/responsible-ai/document-intelligence/data-privacy-security
[A5]: https://azure.microsoft.com/en-us/pricing/details/document-intelligence/
[G1]: https://docs.cloud.google.com/document-ai/docs/processors-list
[G2]: https://docs.cloud.google.com/document-ai/limits
[G3]: https://docs.cloud.google.com/document-ai/docs/reference/rest/v1/Document
[G4]: https://docs.cloud.google.com/document-ai/docs/security
[G5]: https://docs.cloud.google.com/document-ai/docs/regions
[G6]: https://cloud.google.com/products/document-ai/pricing
[M1]: https://docs.mistral.ai/models/ocr-4-1
[M2]: https://docs.mistral.ai/studio/document-processing/annotations
[M3]: https://docs.mistral.ai/resources/known-limitations
[M4]: https://docs.mistral.ai/studio/document-processing
[M5]: https://mistral.ai/cloud/inference/
[M6]: https://docs.mistral.ai/inference/regional-inference
[M7]: https://docs.mistral.ai/resources/languages
[D1]: https://docling-project.github.io/docling/usage/extraction/
[D2]: https://docling-project.github.io/docling/usage/api_server/extraction/
[D3]: https://docling-project.github.io/docling/usage/model_catalog/
[D4]: https://huggingface.co/numind/NuExtract-2.0-2B
[T1]: https://docs.aws.amazon.com/textract/latest/dg/supported-languages.html
[T2]: https://docs.aws.amazon.com/textract/latest/APIReference/API_AnalyzeExpense.html
[L1]: https://github.com/tesseract-ocr/tesseract/blob/main/LICENSE
[L2]: https://gitlab.freedesktop.org/poppler/poppler/-/blob/master/COPYING
