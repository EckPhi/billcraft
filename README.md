# BillCraft

[![Upstream schema](https://github.com/EckPhi/billcraft/actions/workflows/upstream-schema.yml/badge.svg?branch=main)](https://github.com/EckPhi/billcraft/actions/workflows/upstream-schema.yml)

Collects your invoices automatically from websites and email inboxes, keeps them per organization,
and sends them on to a folder, a webhook, Paperless-ngx, sevdesk, Lexware Office or an email address.
It runs on a server (Docker, with a web interface) or on your computer (with a window).

The upstream badge reports one thing: whether Invoice Radar's plugin *schema* still matches the
plugin surface BillCraft supports and has reviewed. It does not mean every upstream plugin has been
run end to end. See [PLUGINS.md](PLUGINS.md#upstream-schema-compatibility).

## Run it on a VPS with Docker

1. Copy this folder to the server.
2. Open `docker-compose.yml` and change `BC_PASSWORD` to a password of your own.
3. Start it:

   ```
   docker compose up -d --build
   ```

4. Open `http://<your-server>:8080` and sign in with that password.

Put it behind HTTPS (for example Caddy or Traefik) before using it over the internet.
Everything is kept in the Docker volume `billcraft-data` (invoices, settings, browser sign-ins).

## First steps

1. **Settings → Plugins**: choose **Official** to install plugins from the public Invoice Radar
   collection, or add your own plugin source. You can also set up an email integration here.
2. **Add an integration** (the + in the sidebar). Save the site's username, password and, if the
   site uses it, the one-time code secret: BillCraft then signs in on its own, also at night.
   Without them, press **Start** once and sign in through the live browser view in **Collect**;
   the sign-in is remembered.
3. **Settings → Export**: add where invoices should go.
4. **Settings → Server**: choose how often to collect automatically (every 24 hours by default).

Signing in yourself: on the server the website browser runs as a real window on a virtual
screen. While an integration waits for you, the **Collect** page shows that window live (noVNC): click,
type, paste and scroll as on your own computer, also for pop-ups, captchas and two-factor prompts, then
press **I'm signed in**. It only goes through BillCraft's own (password-protected) address; set
`BC_VNC=0` to switch it off and use the simpler picture view.

Several organizations: use the organization switcher at the top of the sidebar, or
**Manage organizations**. Each one has its own invoices, vendors, integrations, tags and exports.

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
queues an export. Read-scoped credentials may validate only ZIP exports.

`POST /api/documents/export` takes the same destination selection and optionally
`confirmation: validation_token`. Without confirmation, a batch containing warnings/blockers
returns the report with `queued: false`. Confirming exports only eligible invoices. Check `queued`
before reporting success. Validation is repeated, so changed classifications may require a new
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

## Upload scanned invoices

Mobile clients can send a PDF (up to 20 MiB) to `POST /api/documents/upload?mode=scan`.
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

The HTTP response includes `id`, `status`, `duplicate`, `export_queued`, and `export`
(`not_requested`, `queued`, `held_for_tag`, `held_for_text`, or `not_eligible`); the CLI reports them as described
in [Output and exit codes](#output-and-exit-codes). Re-uploading the same
PDF within an organization returns the existing document ID and leaves its status unchanged.
Scans enter the **Inbox** for review. When available, Poppler and Tesseract read the first page
and fill missing fields from recognized labels. OCR uses German and English (`deu+eng`, the
installed ones of these); set `BC_OCR_LANGUAGES` to change that. A scan remains reviewable when
recognition finds no metadata.

An authenticated client may pass `&auto_export=true`. BillCraft accepts the scan and queues
the existing export workflow only when the client supplies all five metadata fields. Incomplete
scans stay in the Inbox for review, including when recognition suggests the missing fields.
`export_queued` is also `false` when a required tag group blocks export (`export` is then
`held_for_tag`); the scan is sent once it is tagged. When a tagging rule tests the PDF text, the
scan waits until that text has been read and the rules have run (`export` is then
`held_for_text`).
The existing browser PDF import continues to work with the original request and response format.

## Desktop and external instances

The desktop app displays the same web interface as the server in its own window.
There is one interface for invoices, collection, plugins, email, exports, and settings.

```sh
billcraft                                  # local server + desktop window
billcraft --headless                       # server and background jobs only
billcraft serve                            # same as --headless; retained for Docker
billcraft --instance https://billcraft.example.com  # remote window; no local services
```

Desktop mode listens on `127.0.0.1:8787` by default; headless mode listens on
`0.0.0.0:8080`. Override these with `--host`, `--port`, `BC_HOST`, or `BC_PORT`.
The window opens the actual assigned address if the requested port is busy.
Closing the desktop window stops the server and workers it started. A separately
launched headless server runs independently until stopped (Ctrl+C in a terminal).
`--headless` controls the application window; `BC_SHOW_BROWSER` separately controls
whether website integrations show their automation browser.

Use the **Instances** button in the window toolbar to add, edit, or remove named
servers and choose the default at startup. The selector switches between servers
and **Local**. Selecting Local starts local services on demand. An unavailable
saved default falls back to Local and shows an error; select that server again to retry.
An explicit `--instance` (or `BC_INSTANCE_URL`) override never starts local services
unless you select Local. Use **Reload** to retry an unavailable override. Sign in through the server's usual login page in the window.
Server sessions stay in the embedded browser; downloads ask where to save files.
Servers behind a path prefix are supported when the reverse proxy strips that prefix
before forwarding requests (for example `https://example.com/billcraft/`).

Existing named instances and the legacy saved remote URL are retained. The old
**Enable browser links and local web interface** setting is superseded: a local
window always needs its server. `--no-local-web`, `BC_NO_LOCAL_WEB=1`, and the old
native `--screenshot` flag now return an explanatory error. Use `--instance` for a
remote-only window and browser screenshot tools for captures.

### Linux desktop dependencies

Desktop builds require GTK 3 and WebKitGTK 4.1. On Ubuntu 24.04:

```sh
sudo apt-get install libgtk-3-dev libwebkit2gtk-4.1-dev libxdo-dev
cargo build --release
```

Running the Linux desktop release requires `libgtk-3-0t64`, `libwebkit2gtk-4.1-0`,
and `libxdo3`. Server/Docker builds use `cargo build --release --no-default-features`
and do not need desktop libraries. macOS uses the system WebKit framework.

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

To provision a credential, set `BC_PASSWORD`, sign in to the web interface, and open
**Settings → Server → Automation credentials**. Select one organization and any combination of:

| Scope | Permits |
| --- | --- |
| `read` | Invoice/document lists (with tag assignments), the tag catalogue for resolving tag names, PDFs and ZIPs, safe integration summaries, and sanitized collection status/history for that organization |
| `upload` | PDF import/scan upload, including the existing authenticated `auto_export=true` scan behavior |
| `collect` | Start collection for that organization, stop its current collection, or follow its sanitized collection status/history (`billcraft status`) |

Scopes are independent: upload and collect do not imply read. Credentials cannot manage settings,
other credentials, plugins, integration secrets, live browsers, backups, or document mutations.
Collection submission returns a run ID immediately; it does not wait for completion. `ready` is
the CLI default, and bearer-driven runs never wait for interactive browser sign-in. Collection is
still serialized server-wide; another organization's active run can make submission report busy.

**Create and download** downloads the secret once as `billcraft-token.txt`, outside JSON output.
The server stores only its hash. Move it to protected storage and run `chmod 600` before CLI use.
Revoke a managed credential in the same Settings section; subsequent requests fail immediately,
including after a server restart. Portable backups exclude API credentials even when saved
integration credentials are included; provision new API credentials after restoring a backup.
Credential management requires a real password-authenticated session, even on an otherwise open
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
| `invoices upload` | `document_id`, `duplicate`, `status` (`pending`/`accepted`/…), `review` (`needs_review`, `accepted`, or the existing status of a duplicate), `export` (`not_requested`, `queued`, `held_for_tag`, `held_for_text`, `not_eligible`) |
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
`invoices list` follows the server's pagination and returns every invoice as `{"total", "docs"}`.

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

Concurrent profile changes are serialized with a sibling lock file. Loopback profiles bypass
environment proxies so the HTTP loopback exception cannot forward credentials to an outbound proxy.

## Build versions

Push a release tag such as `v1.2.3` or `v1.2.3-rc.1`. When CI passes, the macOS ARM64 disk image
and Linux x86-64 archive are available under [GitHub Releases](https://github.com/EckPhi/billcraft/releases).
Tags such as `v1.2.3-rc.1` are published as prereleases.
The version appears in `billcraft --version` and the web interface. Local builds use the version in
`Cargo.toml` unless `BILLCRAFT_RELEASE_TAG` is set.

## Local storage, backup and restore

BillCraft stores invoice records and settings in `billcraft.sqlite3` and keeps the original
PDF files in `documents/`. On first start it imports an existing `state.json` in one transaction
and leaves that file in place as a pre-migration snapshot. To migrate while BillCraft is closed,
run `billcraft migrate --data /path/to/data`. Keep the full data folder, including the PDFs,
if you need to return to the pre-migration version. The retained JSON reflects the archive only
at migration time.

Open **Settings → Backup & Restore** to select what to include and download a ZIP for every
organization. Upload a ZIP on the same page to restore it to a separate folder under
`restores/` on the BillCraft server. The page shows the new path to use with `--data`
or `BC_DATA_DIR`.

For command-line backups, close BillCraft or stop the server first. Use `--data` to select
a data folder, or omit it to use the usual local folder.

```sh
billcraft backup billcraft.zip
billcraft backup invoices.zip --documents-only
billcraft backup settings.zip --settings-only
billcraft backup transfer.zip --include-credentials
billcraft restore transfer.zip --data /path/to/new-data-folder
billcraft --data /path/to/new-data-folder
```

The default ZIP includes invoices, PDFs, and settings with saved credentials excluded.
`--include-credentials` also includes saved website and email logins, TOTP secrets,
export credentials, custom plugins and integration configuration. This ZIP is not encrypted.
Without that option, custom plugin definitions, arbitrary integration configuration, and
connection URLs that may contain secrets are omitted. Browser sessions, exported copies,
and environment variables such as `BC_PASSWORD` are outside the backup. You may need to
sign in again or update local paths on the destination installation. The text read from PDFs
for tagging rules is not in the backup: the restored instance reads the PDFs again in the
background.

Restore requires a new folder, verifies the PDFs and imports the records before making the
folder available. Point the destination instance at the restored folder with `--data` or
`BC_DATA_DIR`. For the desktop app in a macOS application bundle, use the executable under
`BillCraft.app/Contents/MacOS/billcraft`.

## Define a website plugin

A website plugin is a reusable JSON definition. An integration pairs that definition
with a vendor account and its settings. Choose a stable, unique `id` and a human-readable
`name`, then define three arrays of steps.

| Step list | Purpose |
|---|---|
| `checkAuth` | Check whether the browser is already signed in. |
| `startAuth` | Open the sign-in page and wait for sign-in to finish when needed. |
| `getDocuments` | Find invoices and download or save them. |

Each step has an `action` and the fields it needs. For example, `navigate` takes a
`url`, `click` takes a `selector`, and `downloadPdf` takes a `url` and uses invoice
metadata from the step. An `if` can run nested `then` and `else` arrays. An
`extractAll` can run a `forEach` array for each result. Start with the example in
the plugin editor or a definition from the
[public collection](https://github.com/invoiceradar/plugins).

When you save or import a plugin, BillCraft checks the step structure and points to
the invalid field, for example `getDocuments[0].forEach[1].url`. Indexes start at
zero. Run an integration against the target portal to check selectors, scripts,
and sign-in behavior.

## Settings by environment variable

| Variable | Meaning |
|---|---|
| `BC_PASSWORD` / `BC_PASSWORD_FILE` | Password for the web interface |
| `BC_PORT`, `BC_HOST` | Where the web interface listens (8080, 0.0.0.0 in Docker) |
| `BC_DATA_DIR` | Data folder (`/data` in Docker) |
| `CHROME_PATH` | Chromium for website integrations (included in the image) |
| `BC_PLUGIN_REPO` | Another GitHub plugin collection (`owner/repo`) |
| `BC_VNC` | `1` (Docker default): live browser window via noVNC; `0`: picture view |
| `BC_OCR_LANGUAGES` | Tesseract languages, `deu+eng` by default (the first one leads) |
| `BC_PDF_TOOLS_DIR` | Folder(s) with Poppler and Tesseract, searched before `PATH` |
| `BC_PDF_TEXT_MAX_PAGES`, `BC_PDF_OCR_MAX_PAGES`, `BC_PDF_TEXT_TIMEOUT_SECS` | Limits per PDF (200, 20, 60) |

## On your computer

`cargo run --release` opens the window; the web interface runs alongside on
`http://127.0.0.1:8787` for setting things up. Website integrations need Chrome or Chromium installed.
`billcraft --headless` (or `billcraft serve`) runs only the server and background jobs.

## License

BillCraft is free software under the [GNU Affero General Public License v3.0 or later](LICENSE).
You may run, modify and share it. If you offer a modified version to others over a network, you
must also offer them its source code.
