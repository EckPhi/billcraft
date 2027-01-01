# Automation and scanned uploads

## Automation CLI profiles and credentials

Remote CLI commands work in both desktop and headless builds without starting a local server,
opening the local invoice database, or taking its lock. Configure profiles independently of the
desktop instance selector:

```sh
billcraft profile add production --url https://billcraft.example.com --org YOUR_ORG_ID
billcraft profile default production
billcraft profile list --json
billcraft status --json
billcraft --profile production invoices list --json
billcraft --profile production invoices upload invoice.pdf --metadata metadata.json --json
billcraft --profile production collect --mode ready --json
```

`invoices upload` uses scanned-PDF intake. `--metadata` takes a JSON file with any of `vendor`,
`invoice_id`, `date` (`YYYY-MM-DD`), `amount`, and `currency` (e.g. `EUR`). Export is opt-in:
a scan is exported only with `--auto-export` *and* complete metadata; otherwise it waits in the
Inbox. `collect` starts the server's configured integrations, and newly collected documents follow
the export destinations configured on the server, just like collection started from the web
interface. The older top-level `billcraft upload PDF` still works but is deprecated.

Find organization IDs in **Settings → Server → Automation credentials** after creating a credential
(the API's `/api/orgs` response also includes IDs). Use `profile add ... --replace` to update a profile and `profile remove NAME` to remove one.
An explicit `--profile NAME` takes precedence over the configured default. Unknown profiles,
missing defaults, and unreachable servers fail without falling back to another server or Local.
Desktop `--instance` and `BC_INSTANCE_URL` retain their existing behavior.

Profiles contain URL, organization, and optional credential-source references, never token values.
The configuration file is `~/Library/Application Support/BillCraft/cli-profiles.json` on macOS,
`$XDG_CONFIG_HOME/billcraft/cli-profiles.json` (default `~/.config/billcraft/cli-profiles.json`) on Linux,
and `%APPDATA%/BillCraft/cli-profiles.json` on Windows. Set `BC_CLI_CONFIG` to select another file.

To provision a credential, set `BC_PASSWORD`, sign in to the web interface as an administrator, and open
**Settings → Server → Automation credentials**. Select one organization and any combination of:

| Scope | Permits |
| --- | --- |
| `read` | Invoice/document lists (with tag assignments), the tag catalogue for resolving tag names, PDFs and ZIPs, safe integration summaries, and sanitized collection status/history for that organization |
| `finance` | The [read API for invoices and payments](#read-api-for-invoices-and-payments) of that organization: amounts, tags, service periods and payment status, without files or bank details |
| `upload` | PDF import/scan upload, including the existing authenticated `auto_export=true` scan behavior |
| `collect` | Start collection for that organization, stop its current collection, or follow its sanitized collection status/history (`billcraft status`) |
| `notify` | Tell BillCraft that something changed in the ERP (`POST /api/erp-changes`). It returns no data. See [Notifications from the ERP](financial-integrations.md#notifications-from-the-erp) |

Lists for the `read` scope mark invoices of the [Test invoices](setup.md#test-invoices) integration with
`"test": true`. The `finance` API leaves them out unless the integration allows exports.

Scopes are independent: finance, upload, collect and notify do not imply read, and read does not imply finance. Credentials cannot manage settings,
other credentials, plugins, integration secrets, live browsers, backups, or document mutations.
Collection submission returns a run ID immediately; it does not wait for completion. `ready` is
the CLI default, and bearer-driven runs never wait for interactive browser sign-in. Collection is
still serialized server-wide; another organization's active run can make submission report busy.

**Create and download** downloads the secret once as `billcraft-token.txt`, outside JSON output.
The server stores only its hash. Move it to protected storage and run `chmod 600` before CLI use.
Revoke a managed credential in the same Settings section; subsequent requests fail immediately,
including after a server restart. Portable backups exclude API credentials even when saved
integration credentials are included; provision new API credentials after restoring a backup.
Credential management requires an administrator who signed in, even on an otherwise open
server. The administration API is `GET/POST /api/credentials` and `DELETE /api/credentials/{id}`;
mutations require `X-BillCraft-Admin: 1`. Creation accepts `label`, `org_id`, and `scopes` JSON and
returns a non-cacheable file attachment, while listing returns public metadata only.

### Output and exit codes

Automation commands never prompt. With `--json`, stdout carries exactly one JSON document and
human-readable diagnostics go to stderr; without it, stdout carries a short summary. `--help`
with `--json` prints `{"ok": true, "help": "..."}`. This
contract (version 1) only gains fields; existing fields keep their meaning.

Every successful remote command returns `"ok": true` and `"target": {"profile", "url", "org"}`,
the server and organization the request actually went to, plus:

| Command | Fields |
| --- | --- |
| `status` | `running` (bool), `run`: `null` or `{id, org_id, mode, started_at, finished_at, new_documents, items: [{integration_id, name, status, found, new}]}` for the organization's latest collection |
| `invoices list` | `total`, `invoices`: accepted invoices with `id`, `date`, `vendor`, `invoice_id`, `amount`, `currency`, `status`, `tags`, … |
| `invoices upload` | `document_id`, `duplicate`, `status` (`pending`/`accepted`/…), `review` (`needs_review`, `accepted`, or the existing status of a duplicate), `export` (`not_requested`, `queued`, `held_for_tag`, `held_for_text`, `held_for_same_invoice`, `not_eligible`) |
| `collect` | `run_id`, `mode`, `only` (submission only; follow it with `status`) |

A duplicate upload succeeds with `duplicate: true` and the existing `document_id`. Failures print
`{"ok": false, "error": {"code": "...", "message": "..."}}` and exit with:

| Exit | `code` | Meaning |
| --- | --- | --- |
| 0 | | Success |
| 1 | `internal` | Unexpected failure |
| 2 | `usage`, `rejected` | Invalid command, option, or local file; or the server rejected the request as invalid (other 4xx) |
| 3 | `config` | No profile selected, unknown profile, invalid configuration, or missing/unsafe credential |
| 4 | `auth` | Credential rejected (401) or lacks the scope or organization (403) |
| 5 | `not_found` | Unknown organization or integration (404) |
| 6 | `conflict` | A collection is already running on the server (409); retry later |
| 7 | `network` | Server unreachable or timed out |
| 8 | `server` | Server error, redirect, or unreadable response |

Error messages never include server response bodies or credential values.

For unattended jobs, inject `BC_API_TOKEN` through your CI/secret manager, or set `BC_API_TOKEN_FILE`
to a protected file path. Do not place literal secrets in command arguments, shell history, URLs,
or profile JSON. Alternatively configure a per-profile source with `--credential-env VARIABLE_NAME`
or `--credential-file /absolute/path` on `profile add`. Relative profile credential paths are stored
as absolute paths. Resolution order is an explicit command `--credential-file`, then the selected
profile's own source, then `BC_API_TOKEN` / `BC_API_TOKEN_FILE`. A profile's own source therefore
wins, so a global token exported for one server is not sent to a profile configured for another;
global injection applies only to profiles without a source of their own. Setting both
`BC_API_TOKEN` and `BC_API_TOKEN_FILE` is an error. Empty/missing configured sources fail without trying another source. Unix credential
files must be regular files owned by the current user, inaccessible to group/others, and not
symlinks. File injection fails closed on other platforms; use environment injection there.

The CLI requires HTTPS except on loopback, refuses redirects, and sends credentials only in the
Authorization header. It never echoes remote error bodies or credential values. `--json` writes
operation data or a sanitized error object to stdout; failures have a nonzero exit status.
`invoices list` follows the server's pagination and returns every invoice as `{"total", "invoices"}`.

New managed credentials are bound to one organization. `X-Org`, if present, must match; omitted
headers use the credential's organization. Foreign object IDs and mixed-organization batches are
rejected before side effects. Supplying a bearer (the scheme is case-insensitive) always enforces
its permissions, even if the web interface is open or a browser session cookie is present. Other
`Authorization` schemes, such as Basic credentials forwarded by a reverse proxy, are ignored, and
browser sessions keep signing in with their cookie.

The existing `BC_UPLOAD_TOKEN` remains upload-only across organizations for compatibility. Revoke
it by removing/rotating the environment setting and restarting the server. It can also be supplied
through the CLI's protected credential input. New managed upload credentials use the same upload
pipeline, with organization binding and immediate revocation.

On Unix, the CLI also verifies configuration integrity before sending credentials: the profile
file and its directory must belong to you and must not be writable by group or others. Symlink
configuration files/directories are rejected. Newly created personal configuration directories use
mode 700 and profile files use mode 600. Use a private directory for `BC_CLI_CONFIG` on shared runners.
Bearer invoice lists contain an explicit set of invoice fields, excluding exporter error/response
text and arbitrary provider metadata that could contain other services' credentials.
`service_period` holds the reviewed service period as `{"from": "2026-11-01", "through": "2026-11-30"}`,
or `null` if the invoice has none. `item_service_periods` lists the different periods of its line
items in the same form.

Concurrent profile changes are serialized with a sibling lock file. Loopback profiles bypass
environment proxies so the HTTP loopback exception cannot forward credentials to an outbound proxy.

## Read API for invoices and payments

Other programs, such as reports or your own scripts, can read accepted invoices and their payments
from two addresses:

- `GET /api/v1/invoices`: the accepted invoices of the organization.
- `GET /api/v1/payments`: the payments that the ERP assigned to supplier invoices, and refunds of
  credit notes. They exist once an [ERP connection](financial-integrations.md) reads a bank account.

Both only read, and both need a credential with the scope `finance`. The credential belongs to one
organization, and it opens nothing else. Credentials with `read` cannot open these addresses.

The ERP is the source of truth for payments. BillCraft only has a copy of what the ERP reported, and
it can be older than the ERP. A program that keeps accounts or decides about payments should
read them from the ERP.

```sh
printf 'Authorization: Bearer %s\n' "$(cat /secure/billcraft-token.txt)" |
  curl --fail -H @- 'https://billcraft.example.com/api/v1/invoices?payment_status=unpaid,partial'
```

A reply has this form. Version 1 only gains fields, so ignore those you do not know.

```json
{"version": 1, "items": [], "next_cursor": null,
 "bank_data": {"connected": true, "observed_at": "2026-12-31T08:00:00Z"}}
```

A page has 100 items, or up to 500 with `limit`. To get the next page, repeat the request with
`cursor` set to `next_cursor`, until that is `null`. The items are ordered by `id`, so changes in
between never repeat or skip an item that stays in the list. `bank_data.connected` is `false` as long
as no bank account is selected. No bank data is older than `observed_at`.

- `id` never changes, so use it as the key in the other table. The IDs of payments, bookings and
  accounts belong to the ERP connection. Another ERP connection gives new ones.
- `revision` changes with any other field, except for `payment.covered_through`. Compare it only
  with the revision that you saved for the same `id`.
- Amounts are `{"amount": "120.00", "currency": "EUR"}`, with an exact decimal as text.
- `null` means that BillCraft does not know the value. It never stands for zero.

An invoice that is deleted or returned to the Inbox is missing in the next complete copy. So remove
rows that a complete copy, without filters, does not contain.

### Invoices

| Field | Meaning |
| --- | --- |
| `id`, `revision` | See above |
| `type` | `invoice`, `refund` (a credit note), `receipt`, `outgoing_invoice`, `outgoing_credit_note` or `other` |
| `type_confirmed` | `false` while BillCraft still has to find out whether it is an invoice or a credit note |
| `number`, `invoice_date`, `due_date` | As reviewed in BillCraft |
| `vendor` | `id` and `name` |
| `tags` | The tags that apply, after rules and manual changes, each with `id`, `name` and `group` (`id` and `name`, or `null`). Buildings, cost centers and categories are tags in their groups |
| `service_period` | `{"from", "through"}` for the whole invoice |
| `item_service_periods` | The different periods of its line items |
| `total`, `net`, `tax` | The amounts of the document. `tax` is the sum of `tax_lines` |
| `tax_lines` | `rate`, `net` and `tax` for each tax rate. `null` if nobody recorded them, or if their signs are unclear |
| `erp` | `record`, `state` (`draft`, `posted`, `cancelled` or `deleted`) and `url` of the linked ERP record, or `null` |
| `payment` | What the ERP and the bank bookings say, see below |

The amounts of a credit note are positive, whatever sign is printed on it. So subtract those of type
`refund` when you add up costs, and `outgoing_credit_note` when you add up income. Leave out items
with `"type_confirmed": false`, because nobody knows yet whether to add or to subtract them.

| Field of `payment` | Meaning |
| --- | --- |
| `status` | `unpaid`, `partial`, `paid`, `overpaid` or `credited` (credit notes cover all of it). For a credit note `open`, `partly_refunded`, `refunded` or `assigned`. Otherwise `unknown` |
| `reason` | Why the status is `unknown`, such as `no_bank_data`, `not_linked`, `not_posted`, `coverage` (bookings can be missing) or `stale` |
| `overdue` | `true` only if the due date and the organization's grace days are over, and the bookings show that it is still open. `null` if nobody can tell |
| `total`, `credited` | The total in the ERP, and how much of it credit notes or discounts settled |
| `paid`, `remaining` | Confirmed by bank bookings, and what they leave open. For a credit note, `paid` is what the supplier refunded |
| `pending` | Paid according to the ERP, but not confirmed by a booking |
| `last_booking_date` | The bank's booking date of the last confirmed payment |
| `covered_through` | All bookings from the invoice date up to this day are known |

An unpaid invoice can have been paid after `covered_through`. A due date or a QR code never counts as
a payment.

Every filter narrows the list. An unknown filter, or an unknown or empty value, is refused with
status 400, so a mistake never returns too much.
Only an unknown `vendor`, or an unknown `invoice` in the list of payments, finds nothing instead. Lists are separated by commas.

| Filter | Finds invoices |
| --- | --- |
| `type`, `vendor` | of these types, or of the vendor with this ID |
| `tags`, `tag_mode` | with all of these tag IDs, or with any of them if `tag_mode=any` |
| `tag_group` | with any tag of the group with this ID |
| `invoice_from`, `invoice_through` | with an invoice date in this period |
| `service_from`, `service_through` | with a service period, also of a line item, that overlaps with this period |
| `booked_from`, `booked_through` | with a confirmed payment that the bank booked in this period |
| `payment_status` | with one of these statuses |
| `overdue` | with exactly this value, `true` or `false` |

Dates have the form `YYYY-MM-DD`, and both ends count. An invoice without the date or period that a
filter asks for is not found. So look for `"service_period": null` in the complete list before you
rely on a period for billing.

### Payments

One bank booking can pay several invoices, and one invoice can be paid in parts. Each item is one
such part:

| Field | Meaning |
| --- | --- |
| `id`, `revision` | See above |
| `standing` | Only `confirmed` counts. `reversed` and `retracted` were undone. `missing`, `unverified` and `mismatched` lack a booking that proves them |
| `invoice` | The `id` of the invoice, or `null` if it is not in the list of invoices |
| `invoice_type` | `invoice`, or `refund` for a credit note |
| `amount` | This part, in the currency of the account. Outgoing money is negative |
| `paid` | This part in the currency of the invoice. Money that comes back is negative |
| `booking` | `id`, `account`, `date`, `value_date` and `amount` of the whole booking |

To add up payments, use `amount` or `paid` of the items with `standing=confirmed`. `booking.amount`
is the same in every part of a booking, so count it once for each `booking.id`.

The filters are `invoice` (an invoice `id`), `booked_from`, `booked_through` and `standing`.

The reply never contains the account number or name, nor the counterparty, its IBAN or the text of a
booking. `booking.id` and `booking.account` are made for this API and only tell bookings and accounts
apart.

### What belongs where

BillCraft owns the reviewed invoices, their tags and service periods. The ERP owns the bookings and
payments. BillCraft has no tenants, units, leases or rents, and it does not decide which costs a
landlord can pass on. Keep such data in the other program, next to the BillCraft IDs.

## Upload scanned invoices

Mobile clients can send a PDF (up to 20 MiB) to `POST /api/documents/upload?mode=scan`.
An XML e-invoice is accepted too, but not together with `auto_export=true`.
Use the multipart field `file` and optionally a JSON `metadata` field with `vendor`,
`invoice_id`, `date` (YYYY-MM-DD), `amount` (number), and `currency` (three uppercase letters).
Set `X-Org` to the target organization ID when needed. An unknown ID is rejected.

On a password-protected server, use a signed-in session or configure `BC_UPLOAD_TOKEN` and
send it as `Authorization: Bearer <token>` over HTTPS. This credential grants access to the
upload endpoint across organizations. Store it securely on trusted clients.

For automation, use a protected credential file rather than expanding a bearer secret into
curl command arguments:

```sh
chmod 600 /secure/billcraft-token.txt
billcraft profile add production --url https://billcraft.example.com --org YOUR_ORG_ID
billcraft --profile production invoices upload invoice.pdf --credential-file /secure/billcraft-token.txt --json
```

The HTTP response includes `id`, `status`, `duplicate`, `deleted`, `export_queued`, and `export`
(`not_requested`, `queued`, `held_for_tag`, `held_for_text`, `held_for_same_invoice`, or `not_eligible`); the CLI reports them as described
in [Output and exit codes](#output-and-exit-codes). Re-uploading the same
PDF within an organization returns the existing document ID and leaves its status unchanged.
`deleted` is `true` if that document is in the trash. It stays there until someone restores it.
Scans enter the **Inbox** for review. When available, Poppler and Tesseract read the first page
and fill missing fields from recognized labels. OCR uses German and English (`deu+eng`, the
installed ones of these); set `BC_OCR_LANGUAGES` to change that. A scan remains reviewable when
recognition finds no metadata.

An authenticated client may pass `&auto_export=true`. BillCraft accepts the scan and queues
the existing export workflow only when the client supplies all five metadata fields. Incomplete
scans stay in the Inbox for review, including when recognition suggests the missing fields.
`export_queued` is also `false` when a required tag group blocks export (`export` is then
`held_for_tag`); the scan is sent once it is tagged. Otherwise `export` is `held_for_text`: the scan
waits until its text has been read, because it could be a credit note, and a tagging rule can test
the text. It is then sent, or a person is asked **Invoice or credit note?** first. With
`held_for_same_invoice`, another document seems to be
[the same invoice](payment-review.md#the-same-invoice-from-two-sources), and the scan stays in the
Inbox until a person compares them.
The existing browser PDF import continues to work with the original request and response format.
