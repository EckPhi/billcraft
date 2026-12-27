# VIES supplier VAT pilot

Investigation for [#13](https://github.com/EckPhi/billcraft/issues/13), using the
[#12 seller evidence contract](vendor-matching.md) under [#3](https://github.com/EckPhi/billcraft/issues/3).

**Recommendation, 27 December 2026.** Go ahead with VIES as an advisory check, after
[#77](https://github.com/EckPhi/billcraft/issues/77) and
[#78](https://github.com/EckPhi/billcraft/issues/78). In 13 live lookups for 13
companies in 11 countries, twelve numbers were confirmed as valid and one lookup was throttled. Three
took longer than the 2 seconds a provider currently gets, the slowest 7.9 seconds, and two correct companies came back under a name that differs
from the published one. Raise the time limit and show name differences as something to review.
Request references and invalid real numbers are still untested. A valid VAT number and
corroborated seller identity are independent results.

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
> server to the Commission. Its terms describe checking the VAT numbers of customers in trade
> between EU countries, and do not mention checking suppliers. They forbid other uses, and copying
> or passing on its data, except as needed for legitimate use. Excessive use can get your IP address
> blocked. Check that your setup and use comply before you activate this provider.

Update the second sentence if #78 lets the provider send more than the supplier's VAT number.

## Coverage and observed behavior

| Jurisdiction | Documented or verified | Remaining evidence |
| --- | --- | --- |
| AT, CZ, FI, FR, IT, LV, NL, SE | One live lookup each returned a valid number with a name and address. | One company per country says little about other companies. |
| DE | The live lookup confirmed the number and returned no name or address, as the Commission documents. | None for identity. Expect validity only. |
| DK | The first lookup was throttled (`MS_MAX_CONCURRENT_REQ`). A later one for another company returned a valid number with a name and address after 7.9 seconds. | How often it is slow or throttled is unmeasured. |
| ES | VIES returns no name or address. It confirmed all five submitted details of one company, and rejected only the invented name for another. | Small spelling differences, a wrong address and a missing company type are unmeasured. |
| EL | VIES uses `EL`. The replay maps a printed `GR` prefix to it and keeps the printed value. | Real responses are unmeasured. |
| XI | Northern Ireland only. `GB` numbers are not supported since 2021. | Real responses are unmeasured. |
| Other member states | The Commission publishes no list of countries that return a name and address. | Real responses are unmeasured. |

### Live sample

On 27 December 2026 the probe sent one lookup for each of ten large companies in ten countries,
using VAT numbers the companies publish themselves. It sent the VAT number and the published legal
name, without a requester VAT number.

| Country | Result | Name and address | Returned name equals published name | Time (ms) |
| --- | --- | --- | --- | --- |
| AT | Valid | Yes | Yes | 2,851 |
| CZ | Valid | Yes | Yes | 354 |
| DE | Valid | No | Not comparable | 255 |
| DK | Unavailable, throttled | No | Not comparable | 154 |
| FI | Valid | Yes | Yes | 375 |
| FR | Valid | Yes | No | 2,820 |
| IT | Valid | Yes | No | 251 |
| LV | Valid | Yes | Yes | 1,618 |
| NL | Valid | Yes | Yes | 267 |
| SE | Valid | Yes | Yes | 1,498 |

- **Time:** the median was 364 ms, but AT and FR exceeded the 2-second provider limit. AT was the
  first call, so part of its time may be connection setup.
- **Name matching:** all nine conclusive answers returned `NOT_PROCESSED` for the submitted name.
  Submitting it added nothing for these countries, so send only the VAT number there.
- **Different names:** the FR and IT names differed after ignoring case and spacing. The probe does
  not keep returned names, so the exact difference is unknown. A plain text comparison would have
  flagged two correct companies as conflicts.
- **Throttling:** it can affect even a single, slow sequence of requests. The number was not retried.

**Follow-up lookups on the same day.** Three more companies were checked, one lookup each:

| Case | Name | Street, postal code, city, company type | Time (ms) |
| --- | --- | --- | --- |
| ES, correct details | `VALID` | All `VALID` | 298 |
| ES, invented name, other details correct | `INVALID` | All `VALID` | 598 |
| DK, a different company | Returned, equals the published name | Address returned | 7,899 |

- **ES:** the addresses came from the companies' legal notices, and `ES-3` is the code for an S.L. Both
  numbers were valid. VIES returned no name or address of its own. It judges each detail separately, and
  a wrong name does not make the number invalid. How it treats a small spelling difference, a wrong
  address or a missing company type is untested.
- **DK:** the slowest answer of all 13 lookups. It leaves little room within a 10-second limit.

The ten companies are well known, with numbers taken from their websites. The sample does not measure
OCR errors, small suppliers, invalid numbers or invoices. One lookup per country is not a service level.

The replay accepts the official structure of all 28 service codes. It checks structure only. For NL
the Commission lists any 12 characters, so the replay uses the stricter
[Dutch structure](https://www.belastingdienst.nl/wps/wcm/connect/nl/btw/content/btw-identificatienummer-en-omzetbelastingnummer):
nine digits, `B` and two digits. Codes that allow letters, such as ES, FR and IE, can still hide an OCR error, so an invalid
result should always be shown next to the printed number. Dots and hyphens are not removed, so
numbers printed that way are skipped until a reviewer enters them. The Spanish company in the live
sample prints its number with a hyphen and a space, so a provider should handle it.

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

The test endpoint did not contact real supplier records, so its timings say nothing about national
services. The live sample above is the only evidence for those. Lookups are free of charge.
Operating costs are request limits, support and manual follow-up during outages.

The local replay has 16 observations: nine simulated upstream calls, one cache hit, three
deferrals and three skips. AT has four simulated calls (one valid, one invalid, two unavailable).
DE has two (one valid with identity withheld, one unavailable). EL, ES and PL have one each
(a throttled Greek number, a Spanish name confirmed by matching, and rejected input). The AT valid result produces
a name and address match in one invoice, then a name difference for review when the same VAT appears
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
free-text address coverage are inconclusive. A different returned name is marked `differs`, a cue for
review and never a conflict on its own. Explicit negative component matches can establish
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

## Remaining real-data checks

- **Request references:** repeat a lookup with the operator's own VAT number.
- **ES:** check a small spelling difference, a wrong address and a missing company type.
- **Real invoices:** coordinate with [#6](https://github.com/EckPhi/billcraft/issues/6) for approved
  German and English invoices, including scans and repeated suppliers. Compare hand transcription
  with OCR before evaluating VIES.

Use the [manual probe](../../scripts/ocr_eval/README.md#vies-manual-probe), which accepts up to ten
approved suppliers, sends one request at a time, tries each number once in 24 hours and prints totals
only. Its ten-second timeout applies to each network step, so a slow reply can take longer overall.
The reported time covers the whole request. A production provider needs a limit on the total time. None of these checks blocks #77 or #78.

## Production work

BillCraft gained a supplier provider contract after the first version of this report. Build VIES as
a provider on that contract. A separate built-in adapter would duplicate activation, organization
separation and advisory review.

1. **[#77](https://github.com/EckPhi/billcraft/issues/77): Require acceptance of service terms.**
   Independent of the live sample.
2. **[#78](https://github.com/EckPhi/billcraft/issues/78): Extend the provider contract.** Today a
   provider has 2 seconds and one jurisdiction, cannot send the requester VAT number or
   name and address fields for matching, has no field for match results, and does not limit repeated
   checks of one number across the server. The live sample makes the time limit the first priority:
   allow at least 10 seconds, and preferably 15 because one answer took 7.9 seconds. It also shows that a name difference must not be presented as a firm
   conflict. ES needs optional name, address and company type fields, and a place for the match results.
3. **VIES provider package.** The sample supports creating this issue once #78 is settled.
   Start with the countries that answered, and offer DE as a validity check only. Carry over the outcome rules from this pilot: independent validity
   and identity, unavailable for outages and throttling, no immediate retry, and no effect on
   invoices, vendors, payments or exports.

A provider without #78 would cover one country per package and return validity plus any name and
address the country discloses. It would have no match results or request reference, and would time out on answers as slow as those from AT, DK and FR.

Use [the investigation branch policy](README.md) to promote selectively reviewed implementation
from a fresh branch. Keep these research artifacts on the investigation branch.
