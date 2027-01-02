# Invoice tagging and exports

## Tags and tag groups

Open **Settings → Tags** to classify invoices with your own tags. Put tags in a group when an
invoice should have at most one of them, for example a *Cost center* group with one tag per
cost center. Choosing another tag from the same group replaces the previous one; tags from other
groups and ungrouped tags stay. Assign tags in the invoice details.

Each group can be optional or required. A required group either warns or blocks export:

- **Required (warn on export)**: invoices without a tag from the group are still exported, and
  the export lists them.
- **Required (block export)**: invoices without a tag from the group are not exported, neither
  automatically nor when you export them yourself, until they get one. Held-back automatic
  exports show as *blocked* in the invoice's exports and are sent once the tag is added.

Invoices can be collected, saved and reviewed without tags; requirements are checked at export.
Deleting a tag removes it from its invoices. Deleting a group keeps its tags as ungrouped tags.
A tag's group is chosen when the tag is created and can't change later; create a new tag in the
other group instead. When a group is deleted, invoices keep the tags they show: rule choices you
had replaced or removed in that group don't come back.

### Rule results and manual changes

Tags come from tagging rules or from you, and the invoice details show which: *Rule* or
*Manual*. Your changes are kept apart from the rules' results, so running rules again never
undoes them:

- **Choosing a tag** in a group replaces the rule's choice. The rule's choice stays visible next
  to yours; **Reset** brings it back, including any newer rule result. A tag you choose stays
  even if it was the rule's choice too and the rules later change.
- **Leave empty** keeps a group empty even when a rule chooses a tag for it. For a required
  group the tag is still missing and warns or blocks export as usual.
- **Ungrouped tags** you add stay; ungrouped tags a rule chose and you removed stay removed
  (shown struck through) until you **Undo**.

To change many invoices at once, select them and press **Tags**: set or remove a tag, reset a
group to the rules' result or leave it empty. BillCraft first shows what would change, for
example which tags a new group tag replaces on how many invoices, and applies it after you
confirm.

### Tags and the ERP

If your organization uses an ERP connection, **Settings → ERP Mappings** links tags to ERP records
and can exclude invoices with a tag, for example *Private*. See
[Mappings and preview](financial-integrations.md#mappings-and-preview). Exports ignore both.

### Dividing an invoice

Some invoices belong to several tags of one group, for example an insurance for two houses. In the
invoice, choose **Divide…** in the list of the group. Tick the tags and enter a percentage or an
amount for each one, or use **Equal parts**. The dialog shows what each part is before you save.

- The shares apply to the whole invoice, not to single line items. They have to add up to 100 %, or
  to the total. A percentage has at most two decimal places. An invoice can be divided by one group,
  and by one tag at most in each of the others.
- The total and each tax are divided. Each part is the rounded sum of the shares up to it, minus the
  one before, in the order of the tags. So the parts always add up, and none is a cent or more
  away from its exact value. The net amount of a part is its total without its taxes.
- If you entered amounts and the total changes later, BillCraft shows a warning and neither sends nor exports
  the invoice by month until you divide it again. Percentages apply to the new total.
- **Save these shares for other invoices** keeps percentages under a name. You find them under
  **Settings → Tags → Saved shares**, and a tagging rule can divide invoices by them. Each
  invoice has its own copy, so a later change applies only to new invoices. For older ones that a
  rule divided, use **Re-evaluate invoice tags**.
- Choosing a single tag in the group ends the division. A tag or group that divides an invoice, or
  that saved shares use, cannot be deleted.
- A credit note is divided in the same way.

In the ERP, a divided invoice is one record with its parts, see
[Mappings and preview](financial-integrations.md#mappings-and-preview). In folder patterns, its group is
called `Shared`. Exporters get all tags of the shares.

`POST /api/documents/{id}/shares` takes `basis` (`percent` or `amount`) and `parts`, a list of
`{tag, share}`, or the ID of saved shares as `saved`. With `"dry_run": true` it only returns the parts.
`POST /api/saved-shares` and `PATCH` or `DELETE /api/saved-shares/{id}` take `name` and `parts`. `GET /api/tags`
returns them as `shares`.

### Finding invoices by tag

The invoice list filters by the tags invoices show, after rules and your changes are combined:

- **Has tag…** shows invoices with that tag, whatever its group. With several tags, choose
  **Match all** or **Match any**.
- **Missing tag in…** shows invoices without a tag from a group, also optional groups and groups
  left empty on purpose. A required group that only warns still counts as missing. **No tags at
  all** finds invoices that were never classified.

The filters combine with search, period, vendor and integration, and **select all** selects every
matching invoice, not only the page shown. When an export reports missing tags, **Open invoices to fix tags** opens the list on the reported invoices; choose a missing group to see the invoices
still without it. Once an invoice gets the tag, the list moves on to the next one.

The filters live in the page's address, so a reload keeps them and a copied link opens the same
list on another device or after a restart: `#/invoices?tags=…&tag_mode=any&missing=…`, with `q`,
`period`, `view`, `vendor` and `integration` alongside. A tag, group, vendor or integration in a
link that no longer exists, or that belongs to another organization, is removed with a note
rather than widening the list. Only the export check's invoices stay in memory: there are too
many for an address and they only matter right after an export. Switching organization drops the
filters that belonged to the old one.

Required tag groups appear in the sidebar as **Missing <group>**, with how many invoices still
need their tag, and stay visible at 0 once nothing is missing. Clicking one opens the list on
those invoices. Their counts come from `GET /api/tag-groups`, which gives each group with a
`missing` count: a request of its own, so the frequently polled state stays cheap. Optional
groups get no sidebar entry; filter for them with **Missing tag in…**.

Automation can use the same filters on `GET /api/invoices` (or `POST /api/invoices` with a JSON
body of the same fields): `tags` (comma-separated tag IDs, or an array), `tag_mode` (`all` or
`any`), `missing` (a group ID), `untagged=true`, and `ids` (only these invoices). Tags and groups
of another organization are rejected.

### Tagging rules

Under **Settings → Tags → Tagging rules**, a rule gives invoices tags when all its conditions
hold, for example *vendor is Acme* and *email subject contains "hosting"* → *CC-100*.
Conditions test the vendor, the email subject or the PDF text. Text matches ignore case and
spacing. An invoice without an email subject, or whose PDF text could not be read, doesn't
match a text condition.

A rule assigns at most one tag per group. Rules are ordered: when several match, the highest
wins each group, while the others still add their tags in other groups and their ungrouped
tags. Your manual changes always win over rules (see above), and the invoice details name the
rule behind each automatic tag. Disabled rules don't run. Deleting a vendor disables the rules
that test for it. Merging a duplicate into another vendor moves its rules, but does not run them
again on older invoices, and a rule that tested for both vendors is disabled. A rule left without tags after a tag is deleted is disabled too.

Rules tag new invoices when they arrive and run again when you change an invoice's vendor.
When a rule tests the PDF text, a new invoice is tagged again once its text is read, and its
automatic export waits until then. If extraction was incomplete because tools were missing,
export is released and rules are revisited when a later extraction changes the text. Manual
choices still win. Changing a rule doesn't touch existing invoices. To apply the current rules
to them, use **Re-evaluate invoice tags**: choose an inclusive invoice start
date (or none for all dates) and whether to include invoices without a date. The preview shows
the tags rules would add, remove and replace, how the tags shown change, which manual choices
stay in place, and which invoices couldn't be evaluated for lack of PDF text. Nothing changes
until you apply it. If invoices, tags or rules change in a way that alters the result, preview
again.

### Classifications in exports

In **Settings → Export → Configure pattern**, choose **Add a group folder** to file invoices by
an ordinary tag group, such as Cost center. Folder destinations can inherit the organization's
pattern or use their own pattern with the same picker and preview. For example,
`{{groups.GROUP_ID}}/{{year}}` uses the invoice's effective tag name, after manual overrides.
You can include several group folders. Group IDs in patterns stay valid when groups are renamed.
Names are sanitized for file paths; an unassigned optional/warning group, or a name that becomes
empty after sanitization, uses `Unassigned`. A deleted or unknown referenced group is a pattern
error: edit the pattern to select an existing group. A missing error-required assignment blocks
export regardless of the pattern.

Manual exports validate before sending. If some invoices are blocked, **Export eligible invoices**
sends only the eligible ones after you choose it. With warnings only, **Export with warnings**
proceeds explicitly. **Open invoices to fix tags** opens the affected invoice overview, including
invoices beyond the current page. One-time ZIP exports use the same rules and folder pattern;
downloading an original PDF or making a backup remains available for correction and recovery.
Automatic exports proceed with warnings, which appear in the invoice's export status. Blocked
automatic exports remain pending classification and retry after correction without resending
invoices already completed for that destination.

Renaming or reclassifying affects future exports. Existing exported files are not moved, renamed
or deleted, and completed destinations are not automatically resent. An explicit manual re-export
uses current classifications and may leave an older file in its previous folder. Folder exports
never overwrite a different PDF at the same path: a filename collision adds the invoice ID
(and a counter if needed). Repeating an export with identical content reuses its existing path.

### Tags at the destination

Some destinations have tags of their own. Since BillCraft 2.15.0, they get the tags that an invoice shows:

| Destination | Tags |
| --- | --- |
| Paperless-ngx (plugin 1.2.0) | As tags of the document. Missing ones are added. |
| sevdesk (plugin 1.3.0) | As tags of the voucher |
| Webhook | In [`classification`](#webhook-payload-and-api) |
| Folder and ZIP | As folders, see above |

Lexware Office and email have no tags. Tags never make an export fail: if the destination does not accept
some, the invoice's export says which ones are missing and why. An invoice that was already exported does not get
later tag changes.

### Monthly packages by bank booking date

A folder destination can receive whole months instead of single invoices, for example for a tax
adviser. It needs the [bank data of an ERP](financial-integrations.md#bank-data-and-payments).
Set **Organize by** to **Bank booking month** in the destination settings, and choose the tag group
for folders and totals. Such a destination never exports single invoices. Use **Export month**, check
the preview, and save to the folder or download a ZIP with the same files:

```
2026-12/House 1/2026-12-03_Supplier_184.20.pdf
2026-12/reconciliation_report.pdf
2026-12/export_manifest.csv
```

- Only payments that the ERP confirms with a bank booking count. The invoice date is never used
  instead. An invoice that was paid in two months is in both, each time with the first booking date
  and the amount paid in that month. Refunds are named `refund-20.00`.
- A supplier credit note is in the month in which the refund was booked, as its own document. One that is
  assigned to an invoice instead has no booking, so no package contains it.
- An invoice is **blocked** if you can correct the reason, such as a missing or ambiguous tag of a
  group in the path, a missing tag of a group that blocks export, a missing PDF, an unconfirmed
  payment, or an invoice that is not accepted. The package does not contain it, and the report gives
  the reason.
- **Leave out invoices tagged** keeps for example private invoices away. Only the preview shows
  them. A new destination starts with the tags that are never sent to the ERP. The same applies to
  invoices whose tagging rules still wait for the PDF text. Use a second destination with its own
  folder for your archive.
- Invoices that are not in the ERP have no booking, so no package contains them. This includes
  private invoices that are never sent to the ERP.
- A month is **incomplete** if its bank data is not complete or not recent, an invoice is blocked, a
  payment is not confirmed, the ERP has a paid invoice or a refunded credit note that BillCraft does not have, or a tagging
  rule could not be checked. You can export it anyway. The preview, the report and `incomplete`
  lines in the manifest give the reasons.
- If a PDF is damaged or disappears, nothing is exported.

The manifest has one `exported` line for each payment. Add up `allocated_amount`, and not `invoice_total`,
which repeats on each line. `other_months` names the other months with a confirmed payment of the
same invoice at the time of the export, so a later payment in another month leads to a correction. The manifest is written last, so a month folder without one
is not finished. Export it again to complete it.

A [divided invoice](#dividing-an-invoice) is in the folder `Shared`, once. The manifest has one line for each payment and tag,
with the part of the tag in `allocated_amount` and `bank_amount`, so you can still add them up. Several payments of an invoice
together give exactly its parts. If a package has such an invoice, a last column `payment_amount` has the whole
payment, which repeats on each of its lines.

The column `document_type` is `invoice` or `credit_note`. For a credit note, `allocated_amount` and
`invoice_total` are negative. The column is empty on lines that are not `exported`.

If a supplier's name comes from a company register, `supplier_source` has the credit of the register,
`supplier_source_reference` its reference and `supplier_source_date` the date of the lookup.
`supplier_name_changed` is `yes` if the name was edited in BillCraft since then, otherwise `no`. The report lists the
same under **Sources of supplier names**. A new or removed credit alone does not lead to a correction, and packages
from versions before 2.14.0 stay without these columns and without `document_type`.

Exporting an unchanged month again gives the same run ID and files. If an invoice, tag or payment of
the month changed, the preview offers a **correction**. It adds the new files with
`export_manifest_r2.csv` and `reconciliation_report_r2.pdf`. Earlier files stay, and the new manifest
lists the ones that no longer count as `replaced` or `withdrawn`. The newest manifest always
describes the whole month. You can still download the previous revision as it was.

If you tag an exported invoice so that the destination leaves it out, the correction only has a
`withdrawn` line without its name, number or path. The preview shows which file it is. The recipient
still has the earlier files, so tell them yourself what to delete. A repeated revision also contains
the invoice, because it is delivered as it was.

#### Automatic export

**Export every month automatically** writes each month to the folder on a day of the next month. It
starts with the current month, so turning it on never exports old months. The day begins at midnight
in the time zone of the organization, which you set under **Settings → General**.

- BillCraft exports only a complete month. Otherwise it checks again every hour. After the days that
  you allow for missing data, the history shows **Needs your review**. Complete the data, or export
  the incomplete month yourself.
- If the export fails, for example because the folder is not available, BillCraft tries again, first
  after 5 minutes and then less often. An interrupted export continues with the same revision.
- It never exports a correction. If something changes after the export, the history shows **Changed
  since the export**, and you decide.
- If BillCraft was not running on the day, it catches up on every missed month.
- A month without payments is closed without files.
- After a restore, the automatic export is paused, because the original installation may still write
  to the same folder. Turn the automatic export on again in the destination settings. It starts
  with the current month and keeps its day and grace period.

**Export month** also shows the history with every revision, run ID and open problem.

A path that was exported once stays with its invoice. If a different file has that name in the
folder, nothing is exported until you move it away.

The pattern can be customized with `{{bookingDate}}`, `{{bookingPeriod}}` (such as `2026-12`),
`{{bookingYear}}`, `{{bookingMonth}}`, `{{bookingDay}}` and `{{paidAmount}}`. The folder of the month
always comes first. Patterns by invoice date do not accept these variables.

`POST /api/booking-exports/preview` takes `{destination_id, month}`. `POST /api/booking-exports` also
takes `output` (`folder` or `zip`) and the `validation_token` of the preview as `confirmation`, or the ID of a revision as `repeat` to deliver exactly that one. It
returns HTTP 409 with a new preview if something changed. `GET /api/booking-exports?destination_id=…`
returns the schedule and the history, and `POST /api/booking-exports/retry` tries a waiting month at
once. API credentials have no access, because
the reply contains bank data.

#### Open issues

**Open Issues** in the main menu lists everything that needs a person: unpaid, partly paid and
overpaid invoices, missing tags, PDFs and totals, regular invoices that did not arrive, payment
reminders from vendors, failed exports, months that wait for a review, ERP keys that expire soon, ERP records
that need a decision, bank data that is not recent, and integrations that could not collect. It is
calculated from the current data each time, so a solved issue disappears by itself.

- Payments come from the bookings that the ERP reported. An invoice is only called unpaid while the
  bank data is recent and its bookings are known until at most seven days ago. Otherwise its payment is *unknown*, and the page says how
  many invoices that affects. Invoices without an ERP record are counted separately.
- An unpaid invoice is overdue on the day after its due date, once all bookings through that day are
  known. **Settings → General → Days until
  overdue** adds days to that.
- A **missing invoice** is one that a vendor usually sends and that did not arrive, see below.
- A **payment reminder** is an email in which a vendor asks for money, see
  [Payment reminders](payment-review.md#payment-reminders). If the ERP reports its invoice as paid, the issue says so with
  the booking date, because the two may have crossed. It stays until somebody acknowledges or ignores it.
- **Acknowledge** says that somebody knows about an issue. **Ignore** needs a reason and also leaves
  the amount out of the totals. Both apply until something about the issue changes, for example the
  open amount or the reason of a failure. A decision also ends when the issue is solved. BillCraft
  notices that when somebody opens the page, and checks once an hour. An issue that is solved and
  comes back unchanged between two checks keeps its decision.
- Every decision stays in the database and in backups that contain documents and settings. A backup
  with only one of them keeps the decisions about what it contains.

##### Missing invoices

BillCraft works out from the invoice dates whether a vendor sends invoices every month, every two, three or six
months, or every year. If the next one is late, it is listed with the date it was expected and the last invoice. The
warning goes away when the invoice arrives, also while it still waits in the Inbox. This needs no ERP and no bank data.

- It takes four regular invoices, or three for six months and a year, and two more if both the dates and the prices vary a
  lot. Vendors with irregular invoices get no warning. A vendor whose orders happen to look regular can still get one.
- An invoice is late 7 days after the expected date for a monthly rhythm, and up to 21 days for a yearly one. If the
  dates of a vendor vary more, BillCraft waits longer.
- An invoice with a much later date than usual still counts for the period without one.
- Several contracts with one vendor are followed separately if they have their own tags, or their own nearly constant
  price and day of the month (up to 4 days apart). Otherwise one invoice can hide another that is missing.
- After a new price that is at least three times as high or low, BillCraft waits until it sees the rhythm again.
- Credit notes, documents in the trash, ignored documents and PDFs that are probably not invoices do not count. The same
  invoice from two sources counts once, also if a mailed copy has no number yet.
- The warning names a likely reason: collecting from the integration of the last invoice failed, its sign-in expired, or it
  has not run since the expected date.
- After six months, or a year for a yearly rhythm, BillCraft assumes that the contract ended and the warning
  disappears.
- Under **Vendors → Edit → Regular invoices** you can set the rhythm or choose **No warning**, for example after
  cancelling a contract. Your choice counts more than the calculation: one invoice is enough, and the warning for the
  newest one stays until the next arrives. An ignored vendor only gets warnings if you set a rhythm.

`GET /api/attention` returns the issues, and `POST /api/attention/decisions` takes `issue`, `facts`,
`action` (`acknowledged`, `ignored` or `open`) and `reason`. It answers 409 if `facts` is out of date.
API credentials need the scope `edit`, and see payment issues only with `finance` as well.

#### Notifications

**Settings → Notifications** sends new open issues by email, to a chat or push service, or to a webhook. Everything is off until
you turn it on for an organization. You choose the kinds, one channel with its recipient, and the
hour of the day.

- There is one message a day at most, and none without anything new. BillCraft tells you about an
  issue once. It does so again if the facts change, or if the issue was solved and comes back. An
  acknowledged or ignored issue is left out.
- There is no reminder for an invoice whose payment may be on its way. Reminders about payments wait while the bank data is not recent, and the message says so.
- A message only has the number of issues of each kind. **Name the invoices** adds the name of the
  organization, vendors, invoice numbers, amounts and account names.
- You choose the language of emails and of messages to a service. The JSON for a webhook is always English.
- Email uses the outgoing mail server. You set it up under **Settings → Server**.
  All organizations use the same one.
- **Send a test** sends a message with the settings as you entered them, before you save. For a new
  address that did not pass this test, the button in the title bar says **Save untested**.
- A webhook receives a JSON object by POST with `type` (`open_issues` or `test`), `id`, `counts` and
  `payments_on_hold`, and with details also `organization` and `issues`. The header
  `Idempotency-Key` has the same `id`, which always belongs to the same content. Redirects are not
  followed. The address can contain a secret, so it is never shown again, and backups without
  credentials leave it out.
- After a definite failure BillCraft sends the message again by itself, first after 5 minutes and
  later once a day. If some of its issues are solved by then, the shorter message gets a new `id`.
  Newer issues wait for the next message. If nobody can tell whether a message arrived, for example
  after an error 500 or 502 of a webhook or service, only you can send it again.
- **Payment reminders** tells about reminders from your vendors. Like all kinds, it is off until you turn it on.
- **Backups** tells about a [scheduled backup](setup.md#scheduled-backups) that failed or is overdue. All organizations share
  one schedule, so turn this on for one of them.
- A restored installation sends nothing until you save these settings again.

##### Chat and push services

Choose **Chat or push service** and enter one address in the format of
[Apprise](https://github.com/caronc/apprise) and [Mercurio](https://crates.io/crates/mercurio):

| Service | Address |
| --- | --- |
| Discord | `https://discord.com/api/webhooks/ID/TOKEN`, as Discord shows it |
| Google Chat | The webhook address, as Google Chat shows it |
| Gotify | `gotifys://HOST/TOKEN` |
| Home Assistant | `hassios://HOST/ACCESS_TOKEN` |
| Matrix | `matrixs://USER:PASSWORD@HOST/#ROOM` |
| Mattermost | `mmosts://HOST/TOKEN` |
| Microsoft Teams | The address of a Power Automate workflow, as it is shown there |
| Nextcloud Talk | `nctalks://USER:APP_PASSWORD@HOST/ROOM` |
| ntfy | `ntfy://TOPIC` for ntfy.sh, `ntfys://USER:PASSWORD@HOST/TOPIC` for your own server |
| Pushover | `pover://USER_KEY@API_TOKEN` |
| Rocket.Chat | `rockets://USER:PASSWORD@HOST/#CHANNEL` |
| Signal | `signals://HOST/FROM_NUMBER/TO_NUMBER`, with your own signal-cli-rest-api server |
| Slack | `https://hooks.slack.com/services/A/B/C`, as Slack shows it, or `slack://BOT_TOKEN/#CHANNEL` |
| Telegram | `tgram://BOT_TOKEN/CHAT_ID` |

- For your own server, leave out the last `s` before `://` if it has no HTTPS. `?verify=no` at the
  end accepts a certificate that nobody signed. Anybody between BillCraft and the server can then
  read the message.
- Anybody who knows the name of a topic on ntfy.sh can read its messages. Choose one that nobody can
  guess, especially with **Name the invoices**.
- The address contains a token, so BillCraft encrypts it like other credentials, never shows it
  again, and leaves it out of backups without credentials.
- A message that is too long for the service is cut at the end. The numbers are at its start.
- Some services need several requests for one message, for example to sign in. If one of them
  succeeded and a later one failed, BillCraft does not send the message again by itself.

### Webhook payload and API

Webhook exports add a `classification` object while retaining the existing invoice fields and
`pdfBase64`. Version 1 contains:

- `version`: `1`.
- `tags`: effective tags as `{id, name, group_id}`; ungrouped tags have `group_id: null`.
- `groups`: `{id, name, requirement, tag}` for each group in the organization. `tag` is the
  effective tag object or `null` for an unassigned group. A group by which the invoice is divided has
  `"shared": true` and no `tag`.
- `shares`, only for a divided invoice: `group_id` and `parts`, each with `tag_id`, `tag`, `percent`, `total`
  and `net`.
- `missing_groups`: required-but-empty groups as `{id, name, requirement}`.

Names describe the export-time snapshot; IDs provide stable identity. Hidden automatic choices
and excluded tags are not sent as effective classifications. Mapping these groups to external
accounting concepts, including Odoo, and tag-based destination routing are outside this release.

For API clients, `POST /api/documents/export-validation` accepts `{ids, destination_id}` for
configured destinations or `{ids, for_zip: true}` for ZIP exports. It returns `eligible_ids`,
`blocked`, `warnings`, `validation_required` and a `validation_token`. Both issue lists include
invoice IDs plus `groups` and `group_ids`; an invoice may appear in both lists. The endpoint never
queues an export. `partial` lists earlier deliveries that may have created a record at the
recipient, with `destination_id`, `error`, and the known `references`. They need a confirmation like
warnings do, because sending again can duplicate the record. `eligible_without_partial` contains the
invoices that can be sent without them. Read-scoped credentials may validate only ZIP exports.

`POST /api/documents/export` takes the same destination selection and optionally
`confirmation: validation_token`. Without confirmation, a batch containing warnings/blockers
returns the report with `queued: false`. Confirming exports only eligible invoices. Check `queued`
before reporting success. Set `skip_partial: true` to leave out the deliveries in `partial` instead
of confirming them. Validation is repeated, so changed classifications may require a new
confirmation. ZIP GET/POST endpoints return HTTP 409 with this report until acknowledged (GET
uses a `confirmation` query parameter; POST uses the JSON field). ZIP confirmation tokens come
from ZIP validation, not destination validation. `unavailable_destinations` lists selected destinations
whose exporter is not installed at the time of the request, with `id`, `name` and `error`. Blockers cannot be overridden. ZIP exports
contain only accepted, non-deleted invoices of the request's organization; an ID from another
organization returns 404. Invoices whose PDF file cannot be read are left out and listed in the
`X-Billcraft-Skipped` response header (comma-separated IDs). These changes
replace the previous behavior that started eligible exports before displaying the report.

Full backups preserve classification layers, groups, tags and rule definitions. Invoice-only
backups retain referenced tags/groups, required groups and manual overrides, while intentionally
omitting rule definitions and destination settings. Backups without saved credentials retain
safe custom folder-pattern settings.

### PDF text for tagging rules and search

BillCraft reads the text of every invoice PDF in the background, whether it came from a
website, an email or an upload, so tagging rules can look inside the PDF and not only at the
email subject. It reads the text of every page and uses OCR for pages that are only an image,
such as scans. Collecting and browsing invoices never waits for it, and a PDF that can't be
read is still collected. An unchanged PDF is read once.

The invoice details show what was read: every page, part of the document, no text, or why
nothing could be read. **Settings → About this server** shows whether the tools are installed
and how many invoices are read, waiting or failed. A rule never matches text that could not be
read; such invoices are listed as not evaluated rather than as not matching.

Reading uses Poppler (`pdfinfo`, `pdftotext`, `pdftoppm`) and Tesseract. The Docker image
includes them with English and German OCR data. On a desktop, install them (macOS:
`brew install poppler tesseract tesseract-lang`; Debian/Ubuntu:
`apt install poppler-utils tesseract-ocr tesseract-ocr-deu`; Windows:
`winget install oschwartz10612.Poppler` and the
[Tesseract installer](https://github.com/UB-Mannheim/tesseract/wiki), where you select German under
**Additional language data**). BillCraft also looks in
`/opt/homebrew/bin` and `/usr/local/bin`, so the macOS app finds Homebrew's tools when started
from the Finder. On Windows, it finds both without changes to `PATH`. After installing them, restart BillCraft: invoices that could not be read
for lack of tools are read again.

The search under **All Invoices** also looks inside the PDFs, for example for a meter number, an
address or an item. If an invoice only matches there, the list shows the words around the match.
The search runs on your BillCraft server and sends nothing to another service:

- Enter at least 3 letters or digits. Shorter searches only look at the vendor, invoice number,
  file name, note, email subject and amount.
- Upper and lower case, accents and line breaks don't matter. `Müller` also finds `Mueller` and
  `Muller`, and both of these find `Müller`. `Straße` and `Strasse` find each other.
- Spaces inside numbers with at least 6 digits don't matter: `12345678` also finds `12 34 56 78`. In
  shorter numbers, only a space before the thousands is skipped: `1234` finds `1 234`, but `119` does
  not find `1 19 %`.
- If the text of some invoices is missing, the list says how many the search could miss.

Limits per PDF: the first 200 pages, OCR for up to 20 image-only pages, 1 MiB of text and
60 seconds. An invoice past a limit is marked as partly read.
