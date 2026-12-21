# VIES supplier VAT pilot

Investigation for [#13](https://github.com/EckPhi/billcraft/issues/13), using the
[#12 seller evidence contract](vendor-matching.md) under [#3](https://github.com/EckPhi/billcraft/issues/3).

**Decision for this pilot.** The official REST interface is suitable for continued
synthetic testing. Defer real-supplier lookups and production integration until we confirm
BillCraft's permitted use and retention and evaluate a controlled set of eligible suppliers.
A valid VAT number and corroborated seller identity are independent results.

## Official interface and scope

Checked 2026-12-21. The Commission's [Technical Information](https://ec.europa.eu/taxation_customs/vies/rest-api/technicalInformation/CONTENT)
links the [REST contract](https://ec.europa.eu/assets/taxud/vow-information/swagger_publicVAT.yaml)
(Swagger 2.0, contract version 1.0.0). Use HTTPS under
`https://ec.europa.eu/taxation_customs/vies/rest-api/`. The technical page also documents an
official SOAP interface. REST supplies all three operations needed here.

| Operation | Pilot interpretation |
| --- | --- |
| POST `check-vat-number` | Send `countryCode` and the VAT body. Supply only individually authorized trader fields when requesting their comparison. The response has VAT validity, a request date, and optional identity and field-match data. Both requester VAT fields are required for a request identifier. Issuance with those fields remains to be verified on an eligible real transaction. |
| POST `check-vat-test-service` | Dedicated synthetic test path. The technical page lists the deterministic 100 and 200 values in its SOAP section. We observed the same outcomes on REST with AT and DE. Keep these out of the production endpoint. |
| GET `check-status` | Overall VIES availability plus each jurisdiction's status. Monitoring can be disabled. This is diagnostic information. It cannot establish the outcome of an individual lookup. |

Use the API error envelope along with HTTP status. Access denial, timeouts, national downtime
and per-country or service-wide concurrency limits yield unavailable checks. Unrecognized or
inconsistent response data cannot establish VAT validity. A conclusive negative answer can
reflect lack of intra-EU activation or registration delay. Current results describe the lookup
date. VIES provides no invoice-date lookup in this contract. The issuing tax administration is
the route for an urgent or historical question. [Your Europe VIES guide](https://europa.eu/youreurope/business/finance-and-tax/vat/check-vat-number-vies/index_en.htm)

The authority monitors high invalid traffic and repeated same-day validation of a VAT number.
The official material reviewed supplies neither a numeric public quota nor a price schedule for
this REST interface. The synthetic probes required no account, token or payment. Whether
supplier verification for a BillCraft customer qualifies, and what the customer or a hosted
BillCraft service can keep or display, must be confirmed before a real run. The disclaimer
restricts extraction and redistribution, and the Commission privacy statement restricts
processing to the stated purpose. Confirm the basis for using the service and permitted retention
of derived status and request references. Keep returned names, addresses and raw responses out
of persistent storage until a policy explicitly permits them.
[Commission disclaimer](https://ec.europa.eu/taxation_customs/vies/#/disclaimer) ·
[Commission privacy statement](https://taxation-customs.ec.europa.eu/document/download/a6cea373-9e05-45b8-9edb-e122ef35423a_en)

## Coverage and observed behavior

| Jurisdiction | Documented or verified | Remaining evidence |
| --- | --- | --- |
| AT | VAT syntax is `ATU` and eight digits. The test service returns synthetic positive identity values. | Real name and address coverage and explicit matching are unmeasured. |
| DE | VAT syntax is `DE` and nine digits. Germany withholds registered names and addresses, per the Commission. | Real validity and any permitted matching capability remain unmeasured. |
| ES | The Commission describes confirmation of supplied name/address details. | Confirm API match-field behavior and approved inputs before allowing ES queries. |
| Other jurisdictions, including EL and XI | The official status response lists service codes, including EL and XI. | No real response or format coverage was assessed. The replay allowlist currently covers AT and DE. |

[EU VAT formats](https://euipo.europa.eu/tunnel-web/secure/webdav/guest/document_library/Documents/COSME/VAT%20numbers%20EU.pdf) ·
[Commission privacy statement](https://taxation-customs.ec.europa.eu/document/download/a6cea373-9e05-45b8-9edb-e122ef35423a_en) ·
[Official status endpoint](https://ec.europa.eu/taxation_customs/vies/rest-api/check-status)

Four official synthetic REST requests returned HTTP 200. For both countries, 100 returned
`valid: true`, 200 returned `valid: false`, and the request reference was empty with no requester
VAT pair. Two timed DE test calls took 140 ms and 117 ms, measured end-to-end from one client.
The test endpoint did not contact approved real supplier records. These measurements establish
neither national-backend latency nor a service level. Real availability, cost, request-reference
issuance and identity coverage remain unmeasured. Expected operational costs to price are
request execution, cache and logging controls, support and manual follow-up during outages.

The local replay has 13 observations: six simulated upstream calls, one cache hit, three
deferrals and three skips. AT has four simulated calls (one valid, one invalid, two unavailable).
DE has two (one valid with identity withheld, one unavailable). The AT valid result produces
a name and address match in one invoice, then a name conflict when the same VAT appears
with a different name. The sample also exercises a simulated reference, malformed OCR, a
buyer/portal-only VAT, conflicting country, a national outage, a timeout and throttling. Field
counts and cache behavior are test outcomes rather than coverage estimates. The
[reproduction commands](../../scripts/ocr_eval/README.md#vies-supplier-vat-replay) run offline.

## Evidence, review and revalidation

Require a clear seller VAT claim with page evidence. Preserve the printed value and issuer
evidence. The pilot removes presentation whitespace and folds ASCII case. It keeps leading
zeroes and abstains when an OCR glyph is ambiguous or a format, country or seller role is
unsupported. Keep OCR, reviewer corrections and registry observations independently revisioned.
Use a manual correction as a new query input only after review. Explicit provider matches apply
only to submitted fields. Independently returned values can be compared where permitted and
comparable. Equal normalized address text corroborates the observed text. Differences in
free-text address coverage are inconclusive. Explicit negative component matches can establish
a conflict for that component. Placeholders and echoed trader fields leave the affected fields
inconclusive. A current mismatch on an old invoice is a cue to check historical
evidence and names or addresses in use at the invoice date.

In the proposed #12 review panel, show the printed value and page evidence beside VAT status
and per-field identity results. Show the lookup date, invoice date, source and permitted request
reference. Keep stale or unavailable status explicit. Keep document-only review available.
Linking or changing vendor identity stays a reviewer action. VIES status provides no instruction
to initiate a payment, accept or reject an invoice, or modify exports.

The replay uses a 24-hour window for deduplication and freshness. A per-organization key
includes country, VAT, requester context and submitted fields. Return an independent decision
for each invoice revision. A separate submission guard suppresses duplicate calls across the
pilot without exposing another organization's result. An outage or throttling result pauses the
affected scope in the replay. Keep previous valid or invalid observations visible as dated
history if refresh is deferred. For real use, require explicit revalidation after the window when
permitted, no immediate retry after an uncertain transmission, and a persisted guard with
organization-safe responses. The code exercises one process with an injected deterministic
transport. It does not provide a persistent ledger, real-data ingestion, or a live VAT endpoint.

## Controlled real-data follow-up

Coordinate with [#6](https://github.com/EckPhi/billcraft/issues/6) for approved German/English
invoices and independently verified seller-role evidence, including scans and repeated supplier
invoices. Compare hand transcription to OCR before evaluating VIES. Begin with up to six
distinct eligible suppliers across the approved jurisdictions, one in-flight request, a
ten-second deadline and one attempt per VAT in a rolling 24-hour window, subject to stricter
official guidance. Assign the requester configuration and confirm terms, lawful purpose,
retention and access first. Stop on access denial, unclear authorization or budget exhaustion.
Report attempted and conclusive lookups, field coverage, reference issuance, OCR abstentions,
latency, and operating and access costs. Country capabilities supported by the evidence can
advance independently. Sample size limits any generalization.

## Production issue drafts

1. **Add an opt-in official VIES adapter and scoped evidence storage.** On a fresh development
   branch, add a fixed official endpoint, approved country rules, minimal request payloads, a
   durable dispatch guard, per-org cache, redacted failure metrics and bounded revalidation.
   Gate enablement on the terms and a measured real sample. Acceptance tests cover transport
   and application errors, concurrent and restarted workers, policy-driven expiration, deletion,
   and isolation of requester identities and evidence.
2. **Show VIES observations in reviewed seller identity.** Integrate after #12's revision-aware
   review surface. Present independent VAT, name and address outcomes, time, source and permitted
   reference. Test that late results cannot replace a correction, historical ambiguity remains
   visible, and review has no direct or worker-triggered effects on invoice acceptance, payments
   or exports. Release with live checks disabled until an organization and jurisdiction qualify.

Use [the investigation branch policy](README.md) to promote selectively reviewed implementation
from a fresh branch. Keep these research artifacts on the investigation branch.
