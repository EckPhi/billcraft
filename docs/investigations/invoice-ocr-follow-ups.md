# Invoice OCR follow-up issue drafts

Original planning drafts; do not treat them as current implementation status. Parent investigation:
[#3](https://github.com/EckPhi/billcraft/issues/3). Read the
[recommendation and evidence gaps](invoice-ocr.md) first. None authorizes automatic acceptance.
Child experiments branch from and target `investigation/invoice-ocr`; production changes are
promoted separately according to the [branch policy](README.md), without merging research ancestry.

## Status after children #4/#5 (reviewed 2026-12-21)

See the [child review](invoice-ocr-child-review.md). Existing work overlaps these drafts but does
not complete the generic invoice-extraction roadmap:

| Draft | Current status |
| --- | --- |
| 1: Provider benchmark | Still pending; #6 covers the Mistral/payment pilot. No measured provider winner. |
| 2: Versioned suggestions | Implemented for payment instructions/review; not general invoice fields or tax/line items. Validation corrections tracked in #10. |
| 3: Provider jobs | Four payment OCR adapters implemented, including monthly caps and Azure operation recovery; no completed cross-provider benchmark. |
| 4: Review | Payment UI/API implemented; integrated browser acceptance tracked in #11. Invoice-field suggestion UI remains outside these children. |
| 5: Image intake | PNG/JPEG scan upload implemented in #5 via PDF conversion. Original image-file retention was not added. |
| 6: Tax/line-item export | Remains optional/unimplemented; payment review deliberately does not drive exports. |

New review follow-ups: [#10](https://github.com/EckPhi/billcraft/issues/10) and
[#11](https://github.com/EckPhi/billcraft/issues/11). Keep historical draft scopes below for
reference; avoid creating duplicate issues for capabilities already delivered by #4/#5.

## 1. Complete the provider benchmark and adoption gate

**Problem:** Public examples expose local failures, but do not establish which external tool
improves German/English invoice handling at acceptable cost.

**Scope:** Extend `tests/fixtures/ocr-eval/manifest.json` and `scripts/ocr_eval/` with an approved,
anonymized 30–50-invoice corpus and isolated Azure/Mistral/local Docling-NuExtract runners.
Choose at most three configurations, with one hosted and one local option. Pin provider API,
model and weight revisions; freeze vendor/layout holdout data before tuning. Google is an
alternative hosted runner, not a mandatory fourth integration.

**Acceptance:**

- Record provider access, spend ceiling, allowed processing location/retention and hardware.
- Measure text CER/WER, each core field, absent-value inventions, evidence support, taxes/line
  items where labeled, review corrections, latency including polling/retries, and billable units.
- Include degraded/rotated/mixed inputs, encrypted/corrupt/oversized files, absent fields and
  credit notes. Test schema errors, outage, 429 and ambiguous submit outcomes.
- Publish raw sanitized evidence or a protected retrieval procedure, per-stratum counts,
  actual cost, and a final adopt/no-adopt recommendation against the report's proposed gates.
- Keep synthetic/public sample results separate from the held-out real-invoice results.

**Excludes:** Production providers, import/classification changes, automatic exports.
**Dependencies:** Corpus/access/budget; coordinates document inputs with #2.

## 2. Add versioned extraction results and validated field suggestions

**Problem:** `Extraction` holds text/completion state, while `Document` holds editable fields;
neither models per-field evidence, validation or review ownership.

**Likely files:** `src/model.rs`, `src/database.rs`, `src/store.rs`, `src/scan.rs`.

**Scope:** Separate immutable extraction attempts from editable invoice values. Store provider,
model/config version, page coverage and suggested raw/normalized values with evidence and
review state. Decide explicit storage/migrations rather than using opaque metadata by accident.
Represent monetary validation values as decimals; tax/line-item suggestions need not become
core export fields in this issue.

**Acceptance:**

- Organization isolation applies to attempt reads/writes and evidence retrieval.
- Distinguish missing, illegible, unsupported, conflicting and invalid values; retain original
  suggestions for audit. Validate dates, currency evidence, gross/net and tax arithmetic.
- Enforce page bounds and verify supporting spans/regions. Valid JSON alone cannot approve a field.
- Source/client metadata and human corrections survive reprocessing; placeholders and the
  retailer hosting a PDF cannot become unsupported supplier/number/date values.
- Old documents and text caches remain readable through a reversible migration strategy;
  test backup/restore and organization deletion behavior.

**Excludes:** Provider selection and UI implementation.
**Dependencies:** Stable evaluation contract from draft 1; provider-independent work may start sooner.

## 3. Add an opt-in provider adapter and bounded extraction jobs

**Problem:** Local subprocess execution and missing-tool retry do not provide remote operation
recovery, organization-specific settings or billing idempotency.

**Likely files:** `src/pdf_text.rs`, a focused extraction-provider module, `src/store.rs`,
`src/database.rs`, `src/model.rs`, `src/web.rs`, settings/auth response tests.

**Scope:** Implement only the provider justified by draft 1, behind disabled-by-default
organization settings. Reuse the text contract; keep structured results separate. Store
protected credential references, endpoint/region, model/config version, operation ID and
attempt status. Local-only deployments retain existing behavior.

**Acceptance:**

- Cache/job identity includes organization, original hash and provider/model/config version;
  duplicate uploads/restarts do not duplicate results or blindly resubmit ambiguous remote jobs.
- Poll/recover persisted operation IDs; bounded backoff with jitter and `Retry-After`, deadlines,
  terminal versus retryable failures, safe credential/config failure reporting.
- Scope credentials/results to one organization. Reject foreign object access; redact secrets
  from logs, state APIs, exports and backups without credentials.
- Opt-in states exactly what leaves the host and the configured retention/location. Clean up
  remote files/results when supported; local VLM deployment explicitly disables remote engines.
- Provider outage/disabled mode preserves original PDFs, invoice collection and local fallback.
  Partial coverage remains visible; failures do not turn unseen text into a definite no-match.
- Test deletion/trash while a job is in flight, restart recovery, repeated notifications and
  timeouts after a successful submit. No remote transaction may silently cause two exports.

**Excludes:** More providers, universal plugin framework, email-detection decision logic.
**Dependencies:** Drafts 1 and 2; job/provider boundaries shared with #2.

## 4. Review suggestions with source evidence and preserve export semantics

**Problem:** The Inbox edits current values but cannot compare a suggestion with its source
or distinguish human confirmation from model confidence.

**Likely files:** `web/app.js`, `web/style.css`, `src/web.rs`, `src/rules.rs`, `src/export.rs`,
`tests/web/`, scan API tests in `src/web.rs`.

**Scope:** Show proposed value, supporting page/region and validation findings; allow explicit
accept/edit/reject. Document processing status is separate from document acceptance.

**Acceptance:**

- Keyboard-accessible review shows missing/uncertain fields and unavailable evidence clearly;
  provider confidence is labeled without claiming calibrated correctness.
- OCR-suggested completeness does not automatically accept/export scans. Existing complete
  client-metadata behavior stays covered by regression tests.
- Edits win over future suggestions; a stale review cannot overwrite newer human edits.
- Text retries reevaluate affected rules while retaining manual tag overrides and never
  reestablishing a released export hold. External waiting has a visible, bounded policy.
- Accepted review uses the existing export eligibility/required-tag checks; reprocessing and
  repeated acceptance requests preserve export records and prevent duplicate deliveries.

**Excludes:** Confidence-based automatic acceptance; that needs separate evidence and approval.
**Dependencies:** Drafts 2 and 3.

## 5. Optional: support standalone image intake

**Problem:** Mobile clients currently must send PDF even when their source is JPEG/PNG.

**Likely files:** `src/web.rs`, `src/scan.rs`, `src/store.rs`, `docs/automation.md`, upload tests.

**Scope:** Agree on supported formats, decoded-pixel/file limits, EXIF orientation, original
retention, PDF preview/export conversion and duplicate identity before implementation.

**Acceptance:**

- Test JPEG/PNG orientation, corrupt files and decompression/resource limits.
- Preserve original evidence and documented conversion provenance; define how an original
  image and a derived PDF share identity without bypassing organization boundaries.
- Existing PDF API requests/responses and export compatibility remain covered.

**Dependencies:** Image evidence from draft 1 and a separate intake API decision.

## 6. Optional: expose reviewed tax/line-item data to exports

**Problem:** OCR may return richer fields than BillCraft currently validates or exports.

**Likely files:** `src/model.rs`, validation/storage modules, `src/export.rs`, `src/template.rs`,
destination-specific tests and documentation.

**Scope:** Choose a concrete destination/user need before adding a canonical tax/line-item
schema. Map reviewed data explicitly; do not dump provider JSON into destination payloads.

**Acceptance:** Multiple VAT rates, rounding, credit notes/negative lines, discounts and shipping
reconcile; unavailable fields remain absent; exports consume confirmed values, preserve existing
destination behavior and retain organization isolation. Document unsupported destination fields.

**Dependencies:** Drafts 1, 2 and 4; omit this work if measured benefit does not justify it.
