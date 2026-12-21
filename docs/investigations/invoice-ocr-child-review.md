# Review of merged payment extraction children

Reviewed 2026-12-21 against `origin/main` at `e5ad697afcd46b1dd43163bda3c89e15d989f005`.
Parent: [#3](https://github.com/EckPhi/billcraft/issues/3). Children:
[#4 / PR #8](https://github.com/EckPhi/billcraft/pull/8),
[#5 / PR #9](https://github.com/EckPhi/billcraft/pull/9).

## Assessment

The main payment-review and QR workflows implement the children's intended behavior, with a
remaining shared validation defect and incomplete acceptance evidence. The review does not
justify calling the parent investigation complete or selecting a provider. No production code
was changed during this review; findings were turned into follow-up subissues.

The implementation expanded beyond the initial investigation sequence: four OCR adapters,
production settings/jobs and image upload were merged before the pilot recommendation in #6.
They are opt-in, but opt-in availability is not an accuracy or provider-adoption result.

## Acceptance mapping

| Requirement | Evidence in merged code | Assessment |
| --- | --- | --- |
| Ordinary/attached/standalone printed slips, including no QR | `payment/provider.rs`, `payment/layout.rs`, synthetic attached/standalone/no-QR tests | Implemented; conservative form-label interpretation. Real layout accuracy still unmeasured. |
| Payment values and source page/region, separate from invoice total | `payment.rs`, provider mappings, source endpoint and payment UI | Implemented with page-only evidence fallback. Confirm highlighting/coordinate behavior in browser (#11). |
| Printed/QR conflict visibility | `Instruction::comparison`, `worker::attach_codes`, frontend tests | Implemented. Single form/code pairing on the same page remains explicitly unverified; multiple codes/forms remain separate. |
| Preserve human edits, clears and export state | Revision-checked `Review::apply`, `patch_payment_review`, API/frontend regressions | Implemented and covered by focused tests. No payment initiation path added. |
| Local EPC and Swiss decoding, including text-layer PDFs | `payment/qr.rs`, `payment/qr/swiss.rs`, worker scanning each page | Implemented. Actual pixel fixtures cover rotation, degradation, multiple codes and native-text PDFs. |
| Exact QR payload, source location and non-payment outcomes | Base64 original bytes in `Observation`, normalized region and typed status | Implemented; unsupported/invalid/unrelated/unreadable/notification cases do not expose adoptable payment fields. |
| Input images | `scan::decode_image`, `image_to_pdf`, scan upload API | PNG/JPEG supported through bounded, orientation-aware PDF conversion. Original image bytes are not retained as a separate document. |
| Validation and blanks | Per-field states, exact decimal comparison, national IBAN validation in QR parser | Partially correct: printed/manual normalization is weaker and malformed grouping is repaired. Follow-up #10. |
| Provider lifecycle/fallback | Organization/config/hash jobs, Azure operation persistence, explicit unknown-outcome retries, monthly reservations, local QR fallback | Implemented with mocks/local tests; real-service failure behavior and pricing remain unmeasured. Cached printed evidence preservation fix from PR #9 is present. |

The existing review fixes in PR #9 are present in the merged snapshot: national QR IBAN
validation, optional Swiss suffix diagnostics, cached printed evidence on QR-only retry, and
the Clippy test-module ordering fix. These do not need duplicate issues.

## Confirmed finding: shared field validation (P2)

[Issue #10](https://github.com/EckPhi/billcraft/issues/10) groups two defects at the common
normalization boundary:

- `payment::normalize("iban", ...)` accepts `AT25190430023457320` and
  `AT87A904300234573201`, despite the QR parser correctly rejecting their national format.
  The merged `qr_iban_national_format_is_required_in_addition_to_checksum` test explicitly
  asserts that weaker shared behavior. Printed provider mappings and manual saves use this
  same shared normalizer, so the inconsistency reaches displayed/saved review values.
- The thousands-separator check in `src/payment.rs:448-465` checks groups after the first but
  not the leading group. `.123,45` becomes `123.45`; `1234.567,89` becomes `1234567.89`.
  These should remain invalid rather than silently becoming adoptable amounts.

An isolated test in a disposable copy of the merged source confirmed all four current outputs.
The fix should retain raw evidence and existing saved values, reject invalid new suggestions
and saves, and cover normalization plus provider/review API behavior.

## Validation gap: integrated browser acceptance

[Issue #11](https://github.com/EckPhi/billcraft/issues/11) captures the browser work explicitly
left pending in PR #8. Function-level JavaScript tests do not establish that the real panel,
upload control, page highlights, draft recovery, organization switching, keyboard access and
small-screen layout work together. Use local/provider-mock fixtures; a paid service is not
required. Real-provider extraction quality is separately tracked by #6.

## Verification performed

- Archived the exact merged `main` snapshot into an isolated temporary review directory;
  kept the investigation branch separate.
- `cargo test --no-default-features payment`: **67 passed**, zero failed/ignored in the
  selected payment tests. No claim is made about a full application suite in this review.
- `node --test tests/web/payment-review.test.cjs tests/web/payment-providers.test.cjs`:
  **16 passed**, zero failures.
- One additional isolated reproduction test confirmed the four shared-normalizer outputs
  above; it is a probe of existing behavior, not a passing correctness regression.
- Read the issue criteria, merged PR descriptions/review threads, QR/parser and review/job
  paths, shared provider mapping/validation boundaries and focused tests. No live cloud or
  Docling requests, real-provider accuracy benchmark, or browser visual QA was performed.

## Branch and release implications

Both child PRs were merged into `main`. This differs from the previously agreed child
experiment target, `investigation/invoice-ocr`. Verified that research commits `47e7fd3`,
`1f1b709` and `292ac75` are not ancestors of the reviewed `main`: the investigation artifacts
and their history have not been merged into the release line through those PRs.

Keep the research branch separate and do not retroactively label the earlier benchmark gate
as satisfied. Production fixes for already merged code require fresh branches from `main`
and independent review; research/experimental changes continue to target the investigation
branch. This review does not revert features, enable providers, approve a release or change
branch protection. Whether to hold the merged opt-in feature out of a release pending #6 is
a product/release decision that remains unresolved.

Update #3's evidence state using this review, retain #6 as the provider pilot, and track #10/#11
to completion. General invoice metadata, VAT/line-item accuracy and exports are not completed
by payment instruction review; do not close the parent on the strength of the two child merges.
