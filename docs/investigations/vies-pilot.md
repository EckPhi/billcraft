# VIES supplier VAT pilot

Investigation for [#13](https://github.com/EckPhi/billcraft/issues/13), using the
[#12 seller evidence contract](vendor-matching.md) under [#3](https://github.com/EckPhi/billcraft/issues/3).

**Recommendation, 27 December 2026.** Go ahead with the preparatory work in
[#77](https://github.com/EckPhi/billcraft/issues/77) and
[#78](https://github.com/EckPhi/billcraft/issues/78). Do not ship a VIES provider yet: real
identity coverage, latency and reference issuance are still unmeasured. A small live sample
with approved suppliers decides that. A valid VAT number and corroborated seller identity are
independent results.

The usage terms do not block the recommendation. BillCraft is self-hosted, so the operator
decides whether their use is permitted and confirms it when activating the provider.

## Official interface and scope

Checked 2026-12-21 and 2026-12-27. The Commission's [Technical Information](https://ec.europa.eu/taxation_customs/vies/rest-api/technicalInformation/CONTENT)
links the [REST contract](https://ec.europa.eu/assets/taxud/vow-information/swagger_publicVAT.yaml)
(Swagger 2.0, contract version 1.0.0). Use HTTPS under
`https://ec.europa.eu/taxation_customs/vies/rest-api/`. The technical page also documents an
official SOAP interface. REST supplies all three operations needed here.

| Operation | Pilot interpretation |
| --- | --- |
| POST `check-vat-number` | Send `countryCode` and the VAT body. Supply only individually authorized trader fields when requesting their comparison. The response has VAT validity, a request date, and optional identity and field-match data. Both requester VAT fields are required for a request identifier. Issuance with those fields remains to be verified on an eligible real transaction. |
| POST `check-vat-test-service` | Dedicated synthetic test path. The [test WSDL](https://ec.europa.eu/taxation_customs/vies/checkVatTestService.wsdl) lists 13 deterministic values, including every error. REST gives the same answers for AT, DE, EL and XI. Keep these out of the production endpoint. |
| GET `check-status` | Overall VIES availability plus each jurisdiction's status. Monitoring can be disabled. This is diagnostic information. It cannot establish the outcome of an individual lookup. |

Use the API error envelope along with HTTP status. Access denial, timeouts, national downtime
and per-country or service-wide concurrency limits yield unavailable checks. Unrecognized or
inconsistent response data cannot establish VAT validity. A conclusive negative answer can
reflect lack of intra-EU activation or registration delay. Current results describe the lookup
date. VIES provides no invoice-date lookup in this contract. The issuing tax administration is
the route for an urgent or historical question. [Your Europe VIES guide](https://europa.eu/youreurope/business/finance-and-tax/vat/check-vat-number-vies/index_en.htm)

### Terms the operator has to accept

The Commission's [disclaimer and FAQ text](https://ec.europa.eu/taxation_customs/vies/rest-api/translations?lang=en)
and the [service WSDL](https://ec.europa.eu/taxation_customs/vies/services/checkVatService.wsdl) say:

- **Purpose:** the service lets "persons involved in the intra-Community supply of goods or of
  services" confirm the VAT number "of any specified person". The text describes checking
  customers. It does not mention checking suppliers separately.
- **Data use:** other use, extraction, retransmission and copying are forbidden, apart from what
  is needed "to support the activity of a legitimate user".
- **Limits:** SOAP and REST interfaces are offered openly. No numeric quota or price is published.
  Use recognized as abusive gets the IP address blocked. Single VAT numbers can be blocked too.
- **Dates:** a number can be confirmed only for the current day, never for a past date.

The [Commission privacy statement](https://taxation-customs.ec.europa.eu/document/download/a6cea373-9e05-45b8-9edb-e122ef35423a_en)
also restricts processing to the stated purpose. Keep returned names, addresses and raw
responses out of persistent storage. The current provider contract already treats evidence as transient.

Suggested notice for the terms field in #77, with a link to the
[disclaimer](https://ec.europa.eu/taxation_customs/vies/#/disclaimer):

> VIES is run by the European Commission. Each lookup sends the supplier's VAT number from your
> server to the Commission. Its terms limit what the service may be used for and forbid copying or
> passing on its data. Excessive use can get your IP address blocked. Check that your setup and use
> comply before you activate this provider.

## Coverage and observed behavior

| Jurisdiction | Documented or verified | Remaining evidence |
| --- | --- | --- |
| AT | The number starts with `U`. | Real name and address coverage and explicit matching are unmeasured. |
| DE | Germany withholds registered names and addresses, per the Commission. | Real validity and any matching capability are unmeasured. |
| ES | The database never returns the name or address. Name, address and company type must be submitted together to be validated. | Match results are unmeasured. The probe cannot send a company type yet, so its Spanish results would cover partial input only. |
| EL | VIES uses `EL`. The replay maps a printed `GR` prefix to it and keeps the printed value. | Real responses are unmeasured. |
| XI | Northern Ireland only. `GB` numbers are not supported since 2021. | Real responses are unmeasured. |
| Other member states | Some return a name and address, others do not. The Commission publishes no list. | Real responses are unmeasured. |

The replay accepts the official structure of all 28 service codes. It checks structure only.
Codes that allow letters, such as ES, FR, IE and NL, can still hide an OCR error, so an invalid
result should always be shown next to the printed number. Dots and hyphens are not removed, so
numbers printed that way are skipped until a reviewer enters them.

[Commission FAQ and formats](https://ec.europa.eu/taxation_customs/vies/#/faq) ·
[Commission privacy statement](https://taxation-customs.ec.europa.eu/document/download/a6cea373-9e05-45b8-9edb-e122ef35423a_en) ·
[Official status endpoint](https://ec.europa.eu/taxation_customs/vies/rest-api/check-status)

Four official synthetic REST requests returned HTTP 200. For both countries, 100 returned
`valid: true`, 200 returned `valid: false`, and the request reference was empty with no requester
VAT pair. Two timed DE test calls took 140 ms and 117 ms, measured end-to-end from one client.
A second run on 27 December covered all 13 documented test values for AT, DE, EL and XI. All 52
answers matched the documentation, with a median of 124 ms and a range of 112–197 ms. Every error
came back as HTTP 200 with `actionSucceed: false`, so the status code alone cannot be trusted. The
run exposed two throttling codes, `GLOBAL_MAX_CONCURRENT_REQ_TIME` and `MS_MAX_CONCURRENT_REQ_TIME`,
that the first version reported as inconclusive. They now count as unavailable. `INVALID_INPUT` and
`INVALID_REQUESTER_INFO` are inconclusive and never mean that a VAT number is invalid.

The test endpoint did not contact approved real supplier records. These measurements establish
neither national-backend latency nor a service level. Real availability, cost, request-reference
issuance and identity coverage remain unmeasured. Expected operational costs to price are
request execution, cache and logging controls, support and manual follow-up during outages.

The local replay has 16 observations: nine simulated upstream calls, one cache hit, three
deferrals and three skips. AT has four simulated calls (one valid, one invalid, two unavailable).
DE has two (one valid with identity withheld, one unavailable). EL, ES and PL have one each
(a throttled Greek number, a Spanish name confirmed by matching, and rejected input). The AT valid result produces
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
transport. The separate manual probe keeps an attempt ledger and can reach the live endpoint.

## Controlled real-data follow-up

Coordinate with [#6](https://github.com/EckPhi/billcraft/issues/6) for approved German/English
invoices and independently verified seller-role evidence, including scans and repeated supplier
invoices. Compare hand transcription to OCR before evaluating VIES. Begin with up to six
distinct eligible suppliers across the approved jurisdictions, one in-flight request, a
ten-second deadline and one attempt per VAT in a rolling 24-hour window, subject to stricter
official guidance. The operator confirms the terms and provides the approved suppliers and, optionally, their own
VAT number. Run it with the [manual probe](../../scripts/ocr_eval/README.md#vies-manual-probe),
which enforces these limits and prints aggregate results only. Stop on access denial, unclear authorization or budget exhaustion.
Report attempted and conclusive lookups, field coverage, reference issuance, OCR abstentions,
latency, and operating and access costs. Country capabilities supported by the evidence can
advance independently. Sample size limits any generalization.

## Production work

BillCraft gained a supplier provider contract after the first version of this report. Build VIES as
a provider on that contract. A separate built-in adapter would duplicate activation, organization
separation and advisory review.

1. **[#77](https://github.com/EckPhi/billcraft/issues/77): Require acceptance of service terms.**
   Independent of the live sample.
2. **[#78](https://github.com/EckPhi/billcraft/issues/78): Extend the provider contract.** Today a
   provider has 2 seconds and one jurisdiction, cannot send the requester VAT number or
   name and address fields for matching, has no field for match results, and does not limit repeated
   checks of one number across the server.
3. **VIES provider package.** Create this issue only if the live sample supports it. Start with the
   jurisdictions that qualified. Carry over the outcome rules from this pilot: independent validity
   and identity, unavailable for outages and throttling, no immediate retry, and no effect on
   invoices, vendors, payments or exports.

A provider without #78 would cover one country per package and return validity plus any name and
address the country discloses. It would have no match results and no request reference. Test real latency before relying on the 2-second limit.

Use [the investigation branch policy](README.md) to promote selectively reviewed implementation
from a fresh branch. Keep these research artifacts on the investigation branch.
