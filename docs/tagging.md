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
that test for it; a rule left without tags after a tag is deleted is disabled too.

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

Webhook exports add a `classification` object while retaining the existing invoice fields and
`pdfBase64`. Version 1 contains:

- `version`: `1`.
- `tags`: effective tags as `{id, name, group_id}`; ungrouped tags have `group_id: null`.
- `groups`: `{id, name, requirement, tag}` for each group in the organization. `tag` is the
  effective tag object or `null` for an unassigned group.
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
from ZIP validation, not destination validation. Blockers cannot be overridden. ZIP exports
contain only accepted, non-deleted invoices of the request's organization; an ID from another
organization returns 404. Invoices whose PDF file cannot be read are left out and listed in the
`X-Billcraft-Skipped` response header (comma-separated IDs). These changes
replace the previous behavior that started eligible exports before displaying the report.

Full backups preserve classification layers, groups, tags and rule definitions. Invoice-only
backups retain referenced tags/groups, required groups and manual overrides, while intentionally
omitting rule definitions and destination settings. Backups without saved credentials retain
safe custom folder-pattern settings.

### PDF text for tagging rules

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
`apt install poppler-utils tesseract-ocr tesseract-ocr-deu`). BillCraft also looks in
`/opt/homebrew/bin` and `/usr/local/bin`, so the macOS app finds Homebrew's tools when started
from the Finder. After installing them, restart BillCraft: invoices that could not be read
for lack of tools are read again.

Limits per PDF: the first 200 pages, OCR for up to 20 image-only pages, 1 MiB of text and
60 seconds. An invoice past a limit is marked as partly read.
