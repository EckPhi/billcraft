# Seller identity and reviewed vendor matching

Investigation for [#12](https://github.com/EckPhi/billcraft/issues/12) under [#3](https://github.com/EckPhi/billcraft/issues/3). The prototype is a standalone evaluation runner. Production integration requires separately reviewed work from a fresh development branch.

## Existing behavior and proposed boundary

| Surface | Current behavior and integration decision |
| --- | --- |
| `src/model.rs` | `Vendor` has an opaque ID, organization, display name, domains and acceptance policy. `Document` stores both a vendor string and optional ID. Preserve stable IDs for filtering, rules and existing invoices. Add optional legal identity and evidence. Treat absent legal data on legacy rows as unknown. |
| `src/store.rs::vendor_for` | First case-insensitive exact name or domain match within the org, followed by creation in a separate lock acquisition on a miss. Keep this legacy path out of proposal generation and reviewed writes. |
| `src/email.rs`, `src/plugin.rs`, scan upload in `src/web.rs` | Email uses the From name/domain and vendor acceptance. Collector uses plugin name/homepage and can export at intake. Scan upload can use supplied metadata. These associations provide context with a named source. Generate suggestions against the stored document after intake. |
| `src/pdf_text.rs`, `src/database.rs` | Reuse org- and PDF-scoped extracted text, page coverage and extraction versions. Text can supply a page and quote. Use coordinates when the extractor provides them. |
| `src/web.rs`, `web/app.js` | Invoice PATCH can refresh vendor-based rules and requeue exports. Vendor PATCH can propagate display names and change invoice acceptance and export status. Add dedicated review commands and invoice detail UI. Treat the authorized organization as a required parameter in every review lookup and write. Use existing payment review on main as a reference for revision checking and evidence display. |

[#6](https://github.com/EckPhi/billcraft/issues/6) can provide approved documents, text, page coverage and seller evidence across OCR configurations. [#2](https://github.com/EckPhi/billcraft/issues/2) owns invoice-email detection and attachment selection. Share preprocessing by org and document identity where possible. Sender, subject and attachment names can explain intake context. Seller suggestions cannot classify the message or select an attachment.

## Evidence and candidate decisions

For each seller legal name, trading name, structured address/country, VAT ID and company-register identifier, keep the raw content, normalized value, and present, missing, unreadable, unsupported or conflict state. Record issuer jurisdiction and register namespace on identifier claims. Record invoice revision, page, quote or bounding region, observation time, extraction provider/version and OCR confidence where available. Keep all observations for a conflict. A page missing from the extraction cannot establish absence on the invoice. Preserve seller, buyer, marketplace, payment recipient and invoice portal roles separately. The prototype parses explicit fixture role labels and single-line addresses. Real extraction must establish whether each quoted line supports its assigned role and handle multi-page and multi-seller layouts.

1. Look up exact identifiers using organization, identifier type, issuer jurisdiction, register namespace where applicable and normalized value. Preserve leading zeros and raw OCR glyphs. Enable only reviewed jurisdiction-specific parsers. The replay uses synthetic DE/AT formats and tests format, not issuance. Corrupted, conflicting and unsupported claims need review. A VAT identifier with shared or unknown ownership returns candidates and requires review, even when only one local vendor lists it. The fixture accepts a VAT-only identifier recommendation only with a unique catalog holder and an explicit, externally validated exclusive ownership assertion. Seeded register claims in the supported namespaces stand for authoritative register entries. If an independent exclusive company-register ID resolves the entity, expose the VAT evidence alongside it. Conflicting exclusives require review.
2. Rank remaining same-org candidates using legal names, curated aliases, street, locality, postal code and country. The prototype gives legal name weight 4, address 3 and alias 1 using token overlap, with a 2-point country mismatch penalty. A name-and-address recommendation requires a unique candidate with exact normalized name and address agreement, compatible known countries, and a lead of at least one point over the next candidate. Address equality preserves component order and separators, such as a range dash or a subunit slash. Aliases can rank ambiguous candidates for review. Intake hints are displayed as context. Name or trading-name similarity alone supports a candidate list. A trading name can belong to multiple legal entities.
3. Treat a legally distinct branch as a separate entity where the appropriate registered identity is distinct. A location under the same entity is an address/site claim, with dated evidence. Require review when the branch identity is uncertain. A changed legal name or address with a stable identifier should propose linking and separately offer the changed fields for review. A new-vendor recommendation requires positive seller evidence and a duplicate search. The prototype uses an unmatched supported identifier, name, address and country, and suppresses create if a remaining name/address score reaches 3 or an exact legal or trading name collides with a catalog name or alias. Treat every tier as advisory.

### Registry corroboration

A registry observation carries source and lookup scope, field, raw and normalized observed values, lookup/retrieval timestamp, effective dates where offered, status and reason. Compare document and registry claims field by field. Use the same typed parser as matching for VAT and register IDs, and treat an unparseable value on either side as inconclusive. Match means normalized agreement. Conflict means two comparable observed values differ. Inconclusive covers incomplete data, uncertain mapping, historical ambiguity and unverified zero results. Unavailable covers transport, access or service errors. Display the timestamp and source next to the outcome. A historic address should not automatically contradict a newer document. Record OCR confidence separately and keep the original document observation. Registry corroboration concerns identity fields. Invoice authenticity and IBAN ownership are outside its scope.

The prototype uses replayed conflict and outage observations; tests cover all four outcomes. When a service is unavailable, the reviewer can use document evidence alone and see the outage. Live lookups need opt-in, jurisdiction-specific source and licensing review, minimal query inputs, and explicit cost and retention limits. No live registry or OCR provider is required for this replay.

## Reviewed state changes

The invoice panel shows the current association, ranked vendors, why they were ranked, and a field-by-field comparison with source excerpts and registry results. The reviewer can correct entered values and explicitly approve individual fields. Present unresolved and shared-ID cases with all relevant candidates.

| Action | Transactional effect |
| --- | --- |
| **Link** | Set the invoice vendor ID and its vendor display string for the selected same-org vendor. Record the previous association and the decision's evidence. |
| **Create and link** | Create a same-org vendor with default manual review policy and selected fields, establish exclusive identifier claims where applicable, and link the invoice in the same commit. |
| **Update selected fields** | Apply only explicitly selected values to the chosen vendor and append per-field provenance. Show any superseded human correction and require explicit selection to replace it. Preserve old verified names as dated history and make alias promotion explicit. Updating alone leaves the underlying invoice association as it was. |
| **Reject** | Record the rejected proposal and reason. Keep the existing association and vendor data. |

Record actor, timestamp, proposal and request ID, before/after fields and supporting references. Keep manually chosen values across reprocessing. Retain the current display/name behavior until a separately reviewed policy defines historical labels and paths. Review writes operate on vendor identity and invoice association only. They neither merge vendors nor change status, acceptance policy, payment fields, scheduled exports or existing export state. Ensure automatic rule workers cannot indirectly enqueue an export in response to the vendor review. Include that path in integration tests.

### Storage, concurrency and reprocessing

- Verify organization from authorized request scope against the invoice, candidate vendor, evidence and persisted proposal. Validate that neither record has been removed. Include document/vendor/proposal revisions and an org catalog revision in the command. Return a stale conflict and refreshed proposal when evidence, current association, candidates or target fields changed. A caller can retry an identical committed request using its idempotency key scoped to org and invoice.
- Check candidate collisions within a transaction that stores invoice association, vendor, exclusive ID claims and audit event together. Extend the lock and SQLite transaction boundaries used by `src/store.rs::update_documents` and `src/database.rs::save_changes` rather than splitting them like legacy find-or-create. Unique claims use organization, type, namespace, issuer and identifier and apply only to verified exclusive identifiers. Keep shared identifiers in a separate multi-owner representation. For no-ID creates, compare the org catalog revision and require a refreshed duplicate search after concurrent changes. Escalate legacy duplicates for review without modifying them.
- Cache extraction by organization, PDF identity, extractor/config version and evidence schema. Cache registry lookups by org, source, namespace and normalized query with source-specific expiry. Bound unavailable retries separately and avoid treating failures as negative matches. Rank against current catalog revision. Replaying a changed extraction creates a new immutable proposal revision and leaves accepted corrections and original evidence intact. Suppress identical rejected proposals and resurface materially changed evidence with a revision history. Follow organization deletion and document purge policy for evidence retention.

## Evaluation

Run from the root of the investigation checkout.

```sh
(cd tests/fixtures/vendor-matching && shasum -c holdout.sha256)
python3 scripts/ocr_eval/vendor_matching.py tests/fixtures/vendor-matching/holdout.json --summary
python3 -m unittest discover -s scripts/ocr_eval -p 'test_vendor_matching.py' -v
```

Omit `--summary` for explanations, per-case ranked candidates, source field evidence and registry observations. `development.json` and `holdout.json` contain synthetic transcripts and independent catalog snapshots. The 44-case holdout was checksummed before writing the ranker. Development and holdout use disjoint brands, organization IDs and layout-family labels. Both reuse the same structural parser labels and scenario templates. Each split has 22 German and 22 English cases, 20 expected links, 4 expected creates and 20 expected abstentions. The noisy replay corrupts VAT and obscures register evidence in four held-out cases. These are authored transcript perturbations, with no measured OCR or page-image accuracy.

| Holdout metric | Legacy intake hint replay | Clean seller transcript | Noisy transcript |
| --- | ---: | ---: | ---: |
| Correct links / 20 expected | 4 | 20 | 20 |
| Wrong links / 44 total | 16 | 0 | 0 |
| Missed links / 20 expected | 16 | 0 | 0 |
| Correct candidate in top three / 20 expected | 4 | 20 | 20 |
| Correct create proposals / 4 expected | 0 | 4 | 4 |
| Duplicate create proposals / 20 known links | 0 | 0 | 0 |
| Create proposals on abstention cases / 20 | 0 | 0 | 0 |
| Abstentions / 44 total | 24 | 20 | 20 |
| Correct abstentions / 20 expected | 12 | 20 | 20 |

The legacy comparison exercises the first name/domain match and only attempts a create where an intake hint is supplied. Expected link misses include wrong recommendations and abstentions. On marketplace invoices the legacy domain selects the unrelated catalog vendor. It also recommends that vendor on the portal-only case. A lookalike with exact address/name ranks correctly from document evidence. In shared-VAT and branch cases the prototype surfaces candidates and abstains. In cases with a new name/address, the exact register key supports a link and registry replay surfaces the name discrepancy and address lookup outage. In the four OCR-corruption cases, the prototype lowers the recommendation to name/address, retains the original glyphs, and leaves adoption to the reviewer.

**Decision:** advance the design to a representative supervised evaluation. Use zero wrong identifier-tier suggestions, zero duplicate creates, at least 95% top-three recall among readable existing-vendor cases, and 100% traceability for adoptable fields as provisional gates. Report recall and abstentions over the full holdout and by language and scenario. Require zero unauthorized scope transitions, lost manual corrections or automatic acceptance/export actions in integration tests. A small templated holdout establishes that these branches are exercised, with no production error-rate estimate. Before pilot approval, freeze a new representative PDF holdout with unadapted layouts, confirm the eligible locales and registry access, and report seller-role and per-field accuracy alongside these metrics.

## Implementation issue drafts

1. **Extract seller evidence and propose organization-scoped candidates.** Add legal identity representations and a read-only candidate service in a vendor identity module, with a post-intake adapter to PDF extraction. End-to-end tests cover text/scan pages, marketplace roles, shared IDs and invalid OCR, scoped search, legacy rows and measurable gold labels. Deliver a representative PDF holdout jointly with #6.
2. **Review and transactionally apply vendor identity proposals.** Add revision-aware storage and a dedicated document review API and invoice detail UI. Verify tests for concurrent creates, cross-org IDs, stale records, idempotent retry, rollback, protected manual values, and no export requeue or status transition. Decide how dates, aliases and historical display labels should appear before rollout.
3. **Add registry corroboration for approved jurisdictions.** Add independently cached provider adapters with provenance, field-level comparison, privacy and operating constraints. Verify historical values, conflicts, expiring failures and document-only fallback. Keep registry availability optional.

## Representative PDF evaluation handoff

The [supervised evaluation protocol](../../scripts/ocr_eval/README.md#supervised-seller-matching-on-pdfs)
adds an offline path from application OCR measurements and structured party claims to grouped
matching and evidence scores. The approved independent PDF corpus and frozen annotations,
plus the structured extraction runs, remain prerequisites to measuring representative
accuracy. The transcript replay and its thresholds remain the starting reference.

Confirm the jurisdictions, evidence sources and retention policy in the registry draft.
The transaction draft also needs a decision on whether and when reviewed vendor association
changes recalculate tag rules. Cover both the immediate write and subsequent worker activity
when checking that review does not release a blocked export. Assign seller extraction and
attachment handoff inputs with #6 and #2 before collecting holdout predictions.
