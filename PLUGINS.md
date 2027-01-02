# BillCraft plugins

## Overview
BillCraft collects invoices from websites with plugins: JSON step definitions that it runs in a browser (Chromium, through the DevTools protocol). Plugins use the same format as Invoice Radar's public [plugin collection](https://github.com/invoiceradar/plugins), which you can install from in **Settings → Plugins**, and you can write your own.

## Plugin System

### What Each Plugin Contains
- `id`: Unique identifier (e.g., `amazon`, `google-ads`)
- `name`: Display name  
- `description`: Purpose
- `homepage`: Link to service
- `configSchema`: Settings users can configure (email, account ID, etc.)
- `startAuth`: Steps to log in (navigate, click, type, waitForElement, etc.)
- `checkAuth`: Steps to verify logged-in state
- `getConfigOptions`: Optional steps that find the values a config field can take (accounts,
  teams, workspaces) on the site, with `exposeOption` and `promptOptionSelection`
- `getDocuments`: Steps to extract invoices with metadata (date, amount, type)

### Supported Actions
- **Navigation**: `navigate`, `click`, `type`, `checkURL`, `waitForURL`
- **Element interaction**: `waitForElement`, `checkElementExists`, `click`, `type`, `select`
- **Data extraction**: `extract`, `extractAll`, `extractNetworkResponse`, `runJs`
- **Document handling**: `downloadPdf`, `printPdf`, `waitForPdfDownload`
- **Control flow**: `if`, `waitForCondition`, `sleep`
- **Advanced**: `forEach` pagination, `runJs` custom scripts

- **Configuration choices** (only in `getConfigOptions`): `exposeOption`, `promptOptionSelection`

### Configuration choices (`getConfigOptions`)
Some settings, such as a team or workspace ID, are only known once the person is signed in.
`getConfigOptions` finds them on the site; each `exposeOption` step offers one choice for the
`configSchema` field named by `config`. `option` is text (used as value and label) or
`{"value", "label"}`; a number is taken as text, a missing label falls back to the value, and an
empty or invalid choice is logged and left out. Repeated values are kept once; past 500 choices
for a field the rest are left out (logged once).

The steps run after sign-in:
- from **Load choices** on the integration's Configuration tab (sign in, load, no collecting);
- during a collection, before `getDocuments`, when a field they offer choices for has no value
  and no default.

The choices found are saved on the integration (an empty list when none were found) and the
Configuration tab offers them as a dropdown. They are saved before each `promptOptionSelection`
and when the steps end. Fields the steps did not reach (the run stopped at an earlier prompt)
keep the choices saved before. Then each field is settled, at its
`promptOptionSelection` step or at the end of `getConfigOptions`:
- the saved value is one of the choices: it is kept;
- exactly one choice: it is selected and saved;
- several choices: a run started by hand asks the person in a dialog; the chosen value is
  saved and used by the rest of the run. Cancelling (or stopping the run) leaves that field
  unchanged and ends the run before collecting; choices loaded and values already settled
  earlier in the run stay saved. Scheduled and API runs stop with "Choose a value for … in the
  integration's Configuration";
- no choices: a value entered by hand is kept; otherwise an optional field stays empty and a
  `required` one stops the run with "No choices found for …; enter it in the integration's
  Configuration" (shown like a needed choice, not as a failure).

The validator rejects `exposeOption` and `promptOptionSelection` outside `getConfigOptions`, and a
`config` that `configSchema` does not define.

### Document Types
Each extracted invoice is classified as:
- `invoice`: Standard vendor invoice
- `refund`: Credit/refund note
- `receipt`: Purchase receipt
- `outgoing_invoice`: Invoice sent to customer
- `outgoing_credit_note`: Outgoing credit/refund
- `other`: Miscellaneous document

Set `type` only as far as the website knows it:

- **`refund`** if the website marks the document as a credit note, for example in its own column or
  list. BillCraft keeps it and does not ask, also if the total is positive.
- **No `type`** if the website shows credit notes with a minus. A negative `total` is saved as
  `refund`, any other as `invoice`.
- **`invoice`** if the list holds only invoices. Leave out a minus that does not mean a credit note,
  such as in a list of payments.

A document saved as `invoice` is a contradiction if its `total` is negative or its PDF looks like a
credit note. BillCraft then asks the user and holds the document back from exports and the ERP. The
total is always saved without a minus.

### Selecting network responses

`extractNetworkResponse` waits for a response whose URL contains (or `*`-matches)
`url`. Without `findResponse` it takes the newest such response. With
`findResponse`, a JavaScript function chooses among every matching response whose
body has loaded, oldest first. Each entry has `requestId`, `url`, `method`,
`postData`, `requestHeaders`, `status`, `mimeType`, `responseHeaders` and `body`
(parsed JSON when possible, else text).

The function is called with the whole list and may return one entry
(`list => list.find(...)`) or an array, whose last entry is used
(`list => list.filter(...)`). If it returns anything else, or throws, it is used
as a per-entry predicate instead (`r => r.body.page === 2`; the last entry that
passes wins). Returning an object that is not one of the entries (such as an
entry's `body`) is an error. When nothing is chosen the step keeps polling until
its `timeout` (default 15 s) and the selector runs again only when the list
changes, so it should depend on the entries alone. A selector that throws as a
predicate too fails the step at once.
The chosen body then goes through `transform` as before. `findResponse` supports
BillCraft templates.

### Iframe targeting

`runJs`, `click`, `type`, `waitForElement`, `dropdownSelect`, `extract`, and
`extractAll` accept `iframe`. Omit it or use `false` for the main document;
`true` selects the first iframe in DOM order. A string selects the first iframe
whose resolved `src` contains that string, case-sensitively. Strings support
BillCraft templates; they are substring matches, not wildcards or CSS selectors.
An empty string matches the first iframe. Other JSON types are rejected.

Same-origin and cross-origin frames are supported. Scripts run in the selected
frame's normal page context, including its application globals. Frame lookup
shares the step's timeout; a missing frame fails rather than falling back to the
main page. Existing optional-step rules still apply. The sign-in default for a
missing click element does not skip a missing iframe.

Targeting is explicit on each step. An `extractAll.forEach` child that operates
on iframe rows must repeat `iframe`; an omitted/false target still uses the main
page. Row selectors use the active row in the selected frame, while
`scopeSelector: false` uses the whole selected document. Extraction transforms
and pagination run in the extraction frame. BillCraft also supports `iframe` on
script-based extraction variants, where upstream schema support varies.

Targets are resolved again for later evaluations after a frame navigates or is
replaced. Source matching uses the iframe element's `src`, which can differ
from its current URL after navigation. `waitForNavigation` still observes the
main page only. There is no nested-frame path syntax or implicit frame switch.

### New tabs

When a step's page opens a tab (`window.open`, a `target="_blank"` link), the following steps
act on that tab: waits, extraction, `printPdf` and the live view all use it. A tab opened by the
tab being followed is followed in turn. For an initially empty `about:blank` tab, BillCraft
waits up to two seconds for a URL navigation or document content before continuing. If the
page takes longer to populate, add an explicit `waitForURL` or `waitForElement` before extraction
or `printPdf`.

The tab stays in use until the step list that opened it ends — a `forEach` iteration, an `if`
branch, a snippet or the whole section — whether the list succeeds, stops or fails. Then
BillCraft closes it, together with any tabs it opened that no step picked up, and the page that
opened it, which was left as it was, is in use again. So `click` → `waitForElement` → `printPdf`
inside `forEach` handles one invoice tab per row. A tab that closes itself returns to its opener at
once. Switching to the tab counts as a navigation for a `waitForNavigation` right after the step
that opened it.

New tabs are picked up after each step. A tab that appears later, for example from a timer after
a click returns, is picked up after the next step of the same list ends. If several tabs are
waiting, the newest is used and the others are closed. At the outermost list, a tab created
after the final step returns may remain open until the browser exits. Add a final wait step if
a delayed tab needs to be followed.

Any step accepts `newTab: "ignore"` to leave a tab it opens alone, as before; `"follow"` is the
default. In `startAuth` tabs are left to the person signing in unless the step says
`newTab: "follow"`; any tab still in use when the sign-in steps end is closed. Network responses
the tab received before it was picked up are not available to `extractNetworkResponse`.

### Clicking and typing wait until the target is usable

Inside `extractAll.forEach`, `click` accepts `selector: ""` to click the current
row itself. Keep `scopeSelector` omitted or `true`. Normal visibility and enabled
checks, `force`, `native`, and iframe targeting still apply. The selected frame
must have an active, connected extraction row; an empty selector never falls back
to the whole document. Outside `forEach`, a click needs a non-empty selector.

`click` and `type` wait until their target can actually be used, within the step's own
timeout. The element must be present and connected, visible (a non-zero box, not
`display:none`, `visibility:hidden` or `visibility:collapse`) and enabled (not `disabled`,
not inside a disabled `<fieldset>`, not `aria-disabled="true"`). `type` also requires a field
that is not `readOnly`. A button that appears while still disabled or hidden is therefore no
longer clicked before it can react; the wait re-checks about every 250 ms.
For iframe steps, the owning iframe must also be visible, including when its content is
cross-origin. A visible child box alone does not prove that the frame can receive input.

When the timeout expires the error names the condition that was not met. A target that never
appeared still reports "did not appear", so the sign-in skip below keeps its meaning; a target
that stayed unusable reports `stayed hidden`, `stayed disabled` or `stayed read only` together
with the selector and the elapsed budget. Selector and browser errors are reported unchanged.

`force: true` on `click` or `type` skips that wait and only requires the element to exist. It
is a BillCraft extension for a target a plugin knows is clickable while hidden.

`waitForElement`, `checkElementExists` and `dropdownSelect` keep checking existence only: a
placeholder may come and go, and a native `<select>` often sits behind a styled control.

### Optional steps and timeouts

`runJs`, `click`, `type`, `waitForElement`, `waitForNavigation`, and
`waitForNetworkIdle` accept `optional: true`. An execution error or timeout is logged
and the next step runs. Without that flag, failures stop the flow, including inside
`if`, snippets, and `extractAll.forEach`. Other actions do not gain optional behavior
from an `optional` flag. `stop` still stops the flow.

Navigation has a 10 s deadline covering the browser command and page loading.
A page that never finishes loading fails the operation before later extraction
or saving steps run. Load and navigation errors include the URL, wait, and deadline;
URL diagnostics use the last observed browser events so an unresponsive page cannot
hold up the error message. `waitForNavigation` observes main-page navigation from
before the preceding step, including same-URL reloads and history/hash changes.

Explicit `waitForNavigation` and `waitForNetworkIdle` steps are required unless
`optional: true`. Automatic network-idle settling after `navigate` or pagination
logs a warning and continues when its deadline expires; browser errors still fail.
`navigate.waitForNetworkIdle: false` skips this settling. The idle heuristic still
accepts 500 ms without requests, or 3 s without network activity for long polling.
Load readiness before printing or after pagination remains required.

During sign-in, a click with no `optional` setting may skip a missing target.
`optional: false` makes that click required. This sign-in default does not suppress
errors while clicking an existing target.

Timeouts are in integer milliseconds. Existing defaults are preserved: 10 seconds for
element/click/navigation waits, 30 seconds for network idle, and 15 seconds for
scripts, extraction, typing, PDF retrieval, and PDF-download waits. Zero expires
immediately. `runJs` also accepts an explicit timeout as a BillCraft extension.

Navigation detection and loading share one budget. A navigation wait is armed before
its preceding step, so it observes a click/script navigation even if loading completes
before that step returns. Each wait starts fresh; consecutive waits require distinct
main-frame navigation events. Reloads and same-document changes count; iframe changes
do not. Network idle retains the compatibility allowance for long-polling connections
on an otherwise quiet page.
An `if` timeout governs condition evaluation; an `extractAll` timeout governs each
page evaluation and transform, with a separate budget for its pagination script.
Selector pagination lookup, clicking, and settling share one extraction timeout budget.
Missing or disabled next-page controls finish pagination; selector/browser errors fail
extraction. These budgets do not cover the `forEach` workflow.
Pagination condition waits also fail on script errors or expiry (the explicit extraction
timeout, or 10 seconds by default). Click budgets include the settling delay.
Nested steps retain their own budgets. A false condition selects `else`; a failed
or timed-out condition fails the step.

`downloadPdf` shares one budget across its HTTP request and browser-fetch fallback.
`waitForPdfDownload` includes the file-stability check in its budget. A timed-out
download is not saved. Cancelling a wait does not undo browser actions or terminate
JavaScript already running in the page.

Browser regression tests require Chromium (or `CHROME_PATH`) and a local listener:

```sh
cargo test --no-default-features -- --ignored --test-threads=1 --skip financial::tests::external_adapter_conformance
```

These tests run explicitly in Linux CI; ordinary `cargo test` skips them.

## Upstream schema compatibility

BillCraft reads plugins written against Invoice Radar's schema
([`invoiceradar/plugins/schema.json`](https://github.com/invoiceradar/plugins/blob/main/schema.json)).
So that a change there does not go unnoticed, a scheduled check compares that schema with what
BillCraft supports.

**What it measures.** `scripts/upstream_schema_check.py` reduces the schema to its surface — plugin
fields, sections, step actions and their fields with types, enums, required lists and defaults — and
compares it with `compat/plugin-capabilities.json`. Every upstream action and field is mapped to
`supported`, `differs`, `ignored` or `extension`, with a note where the status needs explaining.
The result therefore covers the schema only. It says nothing about whether a given upstream *plugin*
works: that needs the plugin's own steps to be run against the site.

**Triggers.** The `Upstream schema` workflow runs daily at 04:17 UTC, on demand from the Actions
tab, and on pushes to `main` that touch `compat/`, the checker, its tests, or `src/plugin.rs`. The
daily run is what catches upstream changes while BillCraft itself has no commits. `ci.yml` runs only
the offline parts — the unit tests and `verify-lock` — so an upstream change never turns an unrelated
pull request red.

**What a result means.**

| Step | Exit code | Meaning |
|---|---|---|
| Fetch | non-zero | The schema could not be downloaded. Infrastructure, not compatibility. |
| Check | 0 | The schema matches the mapped surface and the last reviewed revision. |
| Check | 1 | Review needed: unmapped actions or fields, new enum values or types, or structural changes since the last review. |
| Check | 2 | The schema could not be parsed, is not a plugin schema, or the checker failed unexpectedly (for example an invalid capability map). Not an incompatibility. |

A review finding lists the JSON path and what changed. It does not mean plugins are broken: the
upstream schema describes behaviour in prose, and BillCraft sometimes follows Invoice Radar's actual
behaviour where the two disagree (see [Known differences](#known-differences)). Assess each item, map it in `compat/plugin-capabilities.json`, then record the review:

```sh
python3 scripts/upstream_schema_check.py check       # compares with the upstream schema
python3 scripts/upstream_schema_check.py update-lock # records the revision as reviewed
```

`update-lock` refuses to record a revision while items are unmapped, so accepting an upstream
change is always a deliberate step. Both commands accept `--schema FILE` to work offline against a
saved copy. `compat/upstream-schema.lock.json` holds the reviewed surface together with the upstream
commit and blob SHA, so any past result can be reproduced. When review is needed the workflow also
opens a single issue, *Upstream plugin schema needs review*. Later runs comment on it only when the
upstream commit or the findings change, and the first passing run closes it. A run that could not
fetch or parse the schema leaves the issue as it is.

**Badge.** The README badge is this workflow's status, linked to its runs. It reports the latest
schema comparison on `main`; it is not a claim that every upstream plugin was tested end to end, and
on a private repository only people with access see it.

### Known differences

Where BillCraft knowingly departs from the upstream schema, the departure is recorded in
`compat/plugin-capabilities.json`. The map records deliberate extensions and differences, not every
field the runner happens to tolerate.

- Actions upstream does not define: `stop` (ends the flow with `message`) and `waitForCondition`
  (`script`, `interval`, `timeout`).
- Fields upstream does not define: `newTab` (on every step);
  `runJs.timeout`; `scopeSelector` on `waitForElement` and
  `checkElementExists`; `runSnippet.steps`; `pagination.script` and `pagination.waitForCondition`
  on `extractAll`; `force` on `click` and `type`.
- `runSnippet` without `steps` runs the built-in recipes: `getInvoiceFromStripeUrl`,
  `getInvoicesFromStripeBillingPortal` and (BillCraft only) `getInvoicesFromChargebeePortal`.
- `document.type` accepts the upstream values plus `outgoing_credit_note`; an unknown value falls
  back to `refund` or `invoice` by the amount's sign.
- Default waits: `waitForElement`, `waitForURL` and `waitForNavigation` 10 s and
  `waitForNetworkIdle` 30 s, where the schema text says 15 s for all four. Invoice Radar itself uses
  the same defaults as BillCraft.
- `exposeOption` and `promptOptionSelection` are rejected outside `getConfigOptions` (as the schema
  allows them only there), and so is a `config` that `configSchema` does not define. A stored plugin
  that breaks this keeps running, but saving it or updating it from its source fails until it is
  fixed.
- `configSchema.<field>.required` only marks the field in the integration form; it is not enforced.
- During sign-in a click without `optional` skips a missing target; `optional: false` requires it.
- `click` and `type` wait for visible, enabled targets; `type` also requires a writable field.
  `force: true` retains existence-only waiting (see [Clicking and typing](#clicking-and-typing-wait-until-the-target-is-usable)).
- A tab a step opens is followed and closed when its step list ends (see [New tabs](#new-tabs)).
  Invoice Radar loads such a tab in the same view instead; either way the steps after the click act
  on the new content, but BillCraft keeps the opening page for the next row.
- The final sign-in step has no time limit while someone can sign in; unattended server runs stop
  after 90 s.

## Plugin stores

Plugins belong to an organization. Installing, updating, editing and deleting one changes nothing in
another organization, even if both have the same plugin. A new organization has only the plugins that
are included with BillCraft.

A collector that you wrote or edited has no source that another organization could install it from.
Use **Copy to another organization** in its menu. If that organization already has the plugin,
BillCraft shows the differences before it replaces it. Integrations, keys and approvals are not copied.

Open **Settings → Plugins** for every kind of plugin: collectors, data providers, ERP plugins and
exporters. Choose a kind at the top. Each installed plugin shows its status for the selected
organization, and its menu has the edit and delete actions. Data providers and ERP plugins
have a setup page, which you open with **Set up** or **Settings**.

Available updates are at the top of the page, and the menu shows how many there are. If several
organizations need the same update, one row names them and **Update** installs it in all of them. To
update only the selected organization, choose its name above the list. **Update all** leaves out the
plugins that you edited, because an update replaces your changes. BillCraft downloads each release
of the official catalog once. **Check for updates** covers the same organizations as the list. If an update fails in one organization, the others still get it, and the page names the one
that failed. An updated ERP
plugin or data provider stays paused until you approve it again, and so does a
destination whose exporter needs new access. **Finish these updates** lists what is left to do, for
all organizations.

- **All sources** shows the available packages of every source.
- **Official** browses the public Invoice Radar collection.
- **Manage sources** in the web interface or **Add source** in the desktop app adds a named store.
  A local source is an absolute folder on the machine running BillCraft, with JSON files directly
  inside it. A Git source is an HTTPS repository with JSON files directly inside `plugins/`,
  `plugins-v2/`, or both on the catalog branch. For custom Git sources this is the default branch. The existing `plugins/` layout keeps legacy
  collectors at their original update paths. Use `plugins-v2/` for typed packages, including
  new collectors. Git sources require the `git` executable on the BillCraft server. The Docker
  image includes it. Mount local source folders into the container before configuring their paths.
  An **HTTP(S) directory** source points directly at a browsable directory such as
  `https://plugins.example.com/plugins/`. Enable an HTML directory index (for example Apache's
  directory listing or Nginx `autoindex`) with direct links to the JSON files. BillCraft lists and
  downloads those files over HTTP(S), without Git, a clone, or a checkout. Only JSON files directly
  inside that directory are included; parent directories, subdirectories and links to other hosts
  are ignored. A Git forge's repository browser page is not a raw directory index: use Git for
  that repository, or expose its plugin JSON files through a directory index. URLs with credentials
  or query strings are not supported.
  **Manage sources** lists the current sources and lets you edit a custom source's name, type, or
  location, or remove it. Remove its installed plugins before removing the source. The Official
  source is built in and cannot be edited or removed.

HTTP(S) sources use the same install, update-check, preview and update actions as other sources,
fetching the installed plugin's JSON from that directory each time. The built-in Official store
and existing Git sources continue using Git; adding an HTTP(S) source does not convert them.

Installed entries show the file location. Each source and file has its own installation, so
definitions with matching names or IDs can coexist. Existing integrations stay attached to their
installed entry.

Use **Check for update** on an installed entry to compare it with its source. Definitions can declare
a string `version`. Changes within the same declared version do not offer an update. For definitions
without a version, BillCraft compares a fingerprint of the parsed JSON. **Reset** restores the
definition from the last install or update and discards local edits. Both actions show a diff before
you confirm. Catalogs identify incompatible files and explain why they cannot be installed. Edits are saved in BillCraft's
data folder and do not write back to source files.

### Package metadata

Package JSON uses a flat object with `id`, `name`, `version`, `kind`, and integer
`schemaVersion`. Packages in `plugins-v2/` supply all five fields. Existing definitions with
no `kind` are invoice collectors and default to schema version 1. Collectors also support the
explicit kind `invoice-collector` with schema version 1 and the existing collector step schema.

Supplier data providers use `supplier-data-provider` with schema version 1. This schema supports
the five metadata fields and the optional string fields `description` and `homepage`. Save this
example as `synthetic-supplier.json` directly in a server-local source to try the workflow.

```json
{
  "id": "synthetic-supplier",
  "name": "Synthetic supplier provider",
  "version": "1.0.0",
  "kind": "supplier-data-provider",
  "schemaVersion": 1
}
```

Source settings are shared across the BillCraft instance. Installed plugins belong to the selected
organization. Switching organizations does not change catalog visibility. Use a server-local source for
packages that can be shared across the instance. Keep credentials and organization configuration in
their respective runtime settings and out of distributable JSON.

Installing a provider makes its package available to the selected organization. The catalog displays a
compatibility reason for unsupported kinds and schema versions.

#### Translations

Write the texts of a plugin in English. `translations` adds other languages, by two-letter code. Each
key is the English text:

```json
"translations": {
  "de": {
    "API token": "API-Schlüssel",
    "Sent without the tags {0}. {1}": "Ohne die Schlagwörter {0} gesendet. {+1}",
    "The user may not view tags": "Der Benutzer darf Schlagwörter nicht ansehen"
  }
}
```

It works for every kind of plugin and covers the description, the `about` text, the notice of the
service terms, labels, titles, hints and choices of settings, and the messages that a module returns.
In a message, `{0}`, `{1}` and so on stand for values. Use the same ones in the translation, with
[`{+1}` for a value that is a message itself](docs/translations.md#messages-from-the-server). A text without a
translation appears in English. The name of a plugin is usually the same in every language. Its messages in
notifications, in the log and on the command line are in English.

Earlier versions of BillCraft ignore the field. Only a `financial-integration` with it needs
`minBillCraftVersion` `2.17.0` or later.

### Financial integration packages

Use `kind: "financial-integration"` for ERP adapters. The store accepts a ZIP containing
`manifest.json` and raw `plugin.wasm`. The manifest includes the common package metadata,
a SemVer `version`, `schemaVersion: 1`, `contractVersion: 1`, `wasmAbiVersion: 1`,
`wasm: { "sha256": "<module digest>" }`, and the
[`endpoints`](docs/financial-integrations.md#endpoints) that the adapter calls. Optional fields are `description`, `homepage`, `minBillCraftVersion`
and [`authorization`](docs/financial-integrations.md#authorization). The store validates the package and module,
and uses the standard installation and update preview flow.

Installing the package makes it available to the
[financial integration host](docs/financial-integrations.md). Each organization sets up and
approves its own [connection](docs/financial-integrations.md#connection-settings) with the ERP
address, company, and credential. The package manifest excludes those fields. Publish adapter
releases with `minBillCraftVersion` set to the first BillCraft release that can run them.

### Wasm manifest compatibility

Exporter, OCR and Wasm supplier manifests can set `minBillCraftVersion` to the oldest
BillCraft release that supports the package:

```json
"minBillCraftVersion": "2.9.0"
```

Use a stable version with three numbers. The field is optional. BillCraft checks it before the
rest of the package when it lists a source, installs, imports, or updates. An older BillCraft
shows "Requires BillCraft 2.9.0 or later" and keeps the installed version active. Update checks
name the version that is waiting for a newer BillCraft and still offer a compatible one. A release
candidate such as `2.9.0-rc.1` does not meet a minimum of `2.9.0`. If the official catalog
also lists a minimum for the release, both values must match.

BillCraft ignores unknown fields at the top level of these manifests. It rejects unknown fields
in the `settings`, `address`, `key` and `limits` of an OCR provider, and in `hostCapability` and its endpoints, settings `fields`, supplier `capabilities` and `terms`, and
`wasm`.

| Manifest change | What to publish |
| --- | --- |
| Add descriptive top-level metadata | Nothing extra. Older versions ignore it. |
| Add a top-level field that the package needs to work | Set `minBillCraftVersion` to the first release that supports it. |
| Add `terms` to a supplier package | Set `minBillCraftVersion` to `2.10.0`, the first release that asks for confirmation before installation. BillCraft rejects the package below `2.9.0`. |
| Add a field type, or an option in a settings field, `hostCapability`, an endpoint, or `capabilities` | Set `minBillCraftVersion` to the first release that supports it. |
| Remove, rename, or change the meaning of an existing manifest field | A new `schemaVersion`. |
| Return an optional result field that a later release added, such as a failure `code` | Set `minBillCraftVersion` to the first release that supports it. |
| Use supplier `contractVersion: 2` | Set `minBillCraftVersion` to `2.9.0` or later. BillCraft rejects the package otherwise. |
| Make any other change to the JSON exchanged with the module, or to the meaning of an operation | A new `contractVersion`. |
| Change required exports, imports, function signatures, or how buffers are passed | A new `wasmAbiVersion`. |

Also set `minBillCraftVersion` when you move to a new schema, contract, or ABI version, so older
releases can name the version to install. Request access only through `hostCapability`. Older
versions silently ignore a new top-level field, so users could not review access requested there.
The archive must keep a readable `manifest.json` of at most 64 KiB in a ZIP of at most 2 MiB,
because older versions need to read the minimum.

### Supplier lookup packages

Publish runnable supplier packages as ZIP archives with manifest schema version 2. They add
`contractVersion` (`1` or `2`), `wasmAbiVersion: 1`, a `capabilities` object, and a `hostCapability`
object. Publish a ZIP with `manifest.json` and the raw `plugin.wasm`. The manifest's `wasm`
object contains the module's `sha256`. Publish a new `version` such as `1.2.3` whenever the
package changes. BillCraft offers a Wasm package as an update only when its version is newer.
BillCraft displays the digest and capability changes in the update preview and asks each
organization to approve the installed revision.

#### Service terms

If the provider uses a service with its own terms, add the optional top-level `terms` object:

```json
"minBillCraftVersion": "2.10.0",
"terms": {
  "url": "https://registry.example/terms",
  "notice": "Automated lookups need a registered account.",
  "checkedOn": "2026-12-20"
}
```

All three fields are required. `url` is an HTTPS link of at most 2048 characters, without credentials.
`notice` is plain text of at most 1000 characters. It can contain line breaks, but no other control
characters or characters that change the text direction. `checkedOn` is the date you last checked the
terms.

Set `minBillCraftVersion` to `2.10.0` or later, so that the terms are always confirmed before
installation. BillCraft 2.9.0 asks for them only at activation. BillCraft 2.8.0 ignores them, so
packages with `terms` and a minimum below `2.9.0` are rejected.

Before BillCraft installs a package with terms from a plugin source or a URL, it shows the notice, the
link, the date, and the destinations that receive data. Canceling leaves the package uninstalled.
API clients confirm in two steps:

1. `POST /api/plugins/install` or `POST /api/plugins/import` replies with status 409 and a
   `terms_review` object. It contains the `name`, `version`, `terms`, `host_capability`, and
   `package_revision` of the validated package.
2. Send the same request again with `"accept_terms": true` and that `package_revision`. BillCraft
   downloads the package again and refuses it if its content has changed.

This confirmation covers only the installation and is not recorded. Package updates show changed
terms under **Changes**. In both cases, each organization accepts the terms before its lookups.

When someone activates the provider, BillCraft shows its name, the notice, the link, the date, and the
destinations that receive data. They must confirm that the terms permit their setup and use. BillCraft
does not check whether they do, or whether the linked page has changed. API clients send
`"accept_terms": true` with the `package_revision` from `GET /api/supplier-providers`, which differs
from the one used for installation. Activation fails without it.

BillCraft records the time, organization, package revision, and accepted terms. Each organization
accepts the terms separately. Every package update needs a new acceptance, including one that adds
terms to an active provider, and lookups stay blocked until then. Deactivating and activating the provider
also asks again, but changing the settings of an active provider does not. The records are deleted
with the plugin or the organization, and portable backups exclude them.

#### Module interface

The ABI uses a self-contained core Wasm module. Export 32-bit `memory`, an
`alloc(i32 length) -> i32 offset` function, and
`invoke(i32 operation, i32 offset, i32 length) -> i64`. Buffers contain UTF-8 JSON.
The returned high 32 bits are the byte offset and the low 32 bits are the byte length.
Each operation gets a fresh instance.

| Operation | Input | Output |
| --- | --- | --- |
| 0, discover | `{}` | The typed `capabilities` object from the manifest |
| 1, lookup | `{"query": {...}, "retrieved_at": "..."}` | Supplier outcome with typed candidates, field observations, and optional VAT evidence |
| 2, reconcile | `{}` | `{}` after requesting status from the host |

The Rust schema for discovery, supplier queries and evidence is in
[`src/supplier/contract.rs`](src/supplier/contract.rs) for version 1 and
[`src/supplier/contract_v2.rs`](src/supplier/contract_v2.rs) for version 2. BillCraft stamps retrieval time
and enforces transient evidence handling. Guest output does not settle charges. The
module limit is 1 MiB and the package ZIP limit is 2 MiB, with up to 64 KiB for the manifest.
The invocation limits are 16 MiB of linear memory, 10 million fuel, 16 KiB input, 128 KiB output,
and a provider deadline up to 2 seconds, or 15 seconds with contract version 2. BillCraft supplies no WASI imports.

A local provider declares `"hostCapability": {"kind":"local"}` and needs no imports.
The company fixture uses the host's deterministic `synthetic_receipt` capability.
For HTTPS, declare `{"kind":"https","lookup":"https://provider.example/lookup","reconcile":null}`.
Import only `billcraft_supplier_v1.exchange(i32 output_offset, i32 capacity) -> i32`.
Call it at most once per lookup or reconciliation. BillCraft writes the response to the
guest's buffer and returns its length. Discovery has no host calls. BillCraft can request
charge status directly when the guest exits before reaching the status capability.
BillCraft selects the destination and request body and makes a POST to the approved endpoint
with the selected supplier query. Redirects, proxies, and restricted network addresses
are denied. The setup page shows the endpoints before disclosure is authorized.

Providers using free HTTPS endpoints can instead declare named requests:

```json
{
  "kind": "https_endpoints",
  "endpoints": [
    {
      "name": "lookup",
      "url": "https://registry.example/search",
      "method": "POST",
      "content_type": "application/xml"
    }
  ]
}
```

Declare up to eight named endpoints with exact HTTPS URLs. The catalog displays the requested
permissions and organization activation approves them for the installed revision. Import only
`billcraft_supplier_v1.https_request(name_ptr, name_len, body_ptr, body_len, output_ptr, output_capacity) -> i32`.
All six parameters are 32-bit integers. Supply the UTF-8 endpoint name and up to 16 KiB of
request bytes during lookup. The call returns the number of response bytes written, or traps
on a denied or failed exchange. BillCraft accepts one exchange per invocation, `GET` with an
empty body or `POST` with declared `application/json`, `application/xml`, or
`application/soap+xml`. BillCraft selects
the approved URL and method, validates the resolved address and enforces the same response
size, deadline and quota as the JSON transport. Guest formatting should use only the fields
supplied in the typed lookup input. A named capability with `requires_credential: true`
must declare exactly one POST endpoint. BillCraft sends its key as `X-API-KEY` to that exact
URL. Use the existing HTTPS capability for bearer authentication or paid JSON requests.

BillCraft shows an **API key** or **Access token** field for every provider with
`requires_credential: true`. Open the provider's setup page from
**Settings → Plugins** and save the credential before you turn on the provider. Each
organization has its own credential. BillCraft stores it in the instance database,
[encrypted](docs/setup.md#encrypt-saved-credentials) if it has a key, never
shows it again, and deletes it with the plugin or the organization. If a package update changes the
endpoints, BillCraft stops using the credential until you enter it again.

A host operator can provide credentials in deployment secrets instead. Configure
`BILLCRAFT_SUPPLIER_HTTPS_GRANTS` with a JSON array of records with `organization`
(the BillCraft organization ID), `package` (the manifest ID), exact `lookup` and
`reconcile` URLs (or `null` for reconcile), and either `api_key` for a named endpoint or `bearer`.
A credential saved in the settings takes precedence, and removing it falls back to this one. BillCraft attaches the credential at dispatch
and omits it from the guest and package. A paid endpoint needs a credential, a declared maximum and currency,
and a separate status endpoint on the same origin. BillCraft sends `{"operation_key":"...",
"query":{...}}` for submission and just `{"operation_key":"..."}` for status. A paid
endpoint must treat the operation key as idempotent and return
`{"receipt":{"status":"charged","minor":2},"evidence":{...}}` for a known charge.
The other receipt statuses are `uncharged` and `pending`. Status responses omit evidence.
BillCraft records the receipt and blocks new paid lookups when the charge is uncertain.

#### Contract version 2

Use `contractVersion: 2` for services that cover several countries, check VAT numbers, or compare
submitted details. Version 1 packages keep working unchanged. The Wasm interface is the same.

```json
"contractVersion": 2,
"minBillCraftVersion": "2.9.0",
"capabilities": {
  "jurisdictions": ["AT", "ES"],
  "identifiers": [{"namespace": "vat", "requires_holder": false, "format": "vat"}],
  "name_and_locality": false,
  "match_fields": [{"field": "legal_name", "jurisdictions": ["ES"]}],
  "requester_vat": true,
  "policy": {
    "timeout_ms": 15000,
    "requests_per_minute": 10,
    "server_requests_per_minute": 30,
    "repeat_limit": {"lookups": 3, "seconds": 86400},
    "reuse_seconds": 86400,
    "retention": "transient",
    "charge": null,
    "requires_credential": false
  }
}
```

| Capability | Behavior |
| --- | --- |
| `jurisdictions` | Up to 64 country codes. The reviewer selects one, and BillCraft rejects evidence for another. |
| `format: "vat"` | BillCraft removes spaces, dots and hyphens and shows the printed and the submitted number. The number needs its country prefix. A printed `GR` becomes `EL`. BillCraft never replaces or adds characters. |
| `company_search` | The provider finds companies by name for **Search company register** in the **Add vendor** form, without an invoice. See [Company search](#company-search). |
| `match_fields` | Details the source compares: `legal_name`, `street`, `postal_code`, `city` and `company_type`, an official code such as `ES-3`. The query has them in `match_fields`, only for the listed countries. |
| `requester_vat` | The query can include the organization's own VAT number in `requester_vat`. BillCraft drops a `request_reference` returned without it. |
| `timeout_ms` | Up to 15000. Providers above 2000 share two of the four lookup workers. A timeout is reported as unavailable. |
| `server_requests_per_minute` | The limit for all organizations together. `requests_per_minute` still applies to each one. |
| `repeat_limit` | Conclusive lookups of one identifier per organization, whichever details are submitted. The same number of submitted lookups may end without an answer, counted over at most an hour. Lookups that never reached the service do not count. |
| `reuse_seconds` | How long BillCraft can show a conclusive VAT result again, up to 24 hours. |

`format`, `company_search`, `match_fields`, `requester_vat` and the last three limits are optional. Each organization approves
every match field and the requester VAT number separately at activation. API clients send them as
`"approved_fields": {"match_fields": ["legal_name"], "requester_vat": true}`. Anything that is not
declared, approved and relevant to the selected country stays in BillCraft.

Version 2 results add:

- **`vat.matches`:** a list such as `[{"field": "legal_name", "result": "invalid"}]`. Results are
  `valid`, `invalid` or `not_processed`, and only submitted fields are accepted. A rejected detail
  conflicts on its own. It affects neither VAT validity nor the other details.
- **`not_checked` status:** for input that the source does not accept. Never report it as an invalid number.
- **`retry_scope`:** `jurisdiction` (the default) or `service`. With `retry_after_seconds`, it pauses that
  part of the service for every organization. An HTTP 429 reply to a named endpoint pauses the service.

Mark submitted values that the source repeats as `echoed`. If a returned value equals a submitted one,
BillCraft relies on the match result. A returned name that differs is still marked for review. `vat.registration.id` must be the submitted number.

##### Company search

Declare `"company_search": {"save": ["legal_name", "registered_office"]}` if the source can search
companies by name. Set `minBillCraftVersion` to `2.11.0` or later. `save` lists the returned fields that the terms of the
source allow users to save in a vendor. BillCraft fills in only those.

1. The user enters a name and optionally a locality. The provider receives a `name_location` query.
   Unlike in an invoice review, `locality` can be empty. If the source cannot narrow a search by
   locality, filter the results in the provider.
2. Return up to 32 companies with the legal name, the locality or registered office, and the register
   reference as `record.namespace` and `record.id`. Use `ambiguous` for several companies and
   `candidates` for one. Set `"more": true` with `ambiguous` if the source found more.
3. After the user selects a company, BillCraft sends an `identifier` query with its reference if the
   provider declares that namespace. Return the current record. Otherwise BillCraft uses the search result.

BillCraft fills in the vendor form and shows `record.source`, the reference and the date of the lookup.
The user reviews the form and saves it. BillCraft saves this note with the vendor, so `record.source`
must contain the credit that the terms require and name what the provider changed, for example an
address joined into one line. The note shows if the user changes the name or address. It goes away
when the user removes it or replaces the values completely, so that no word is the same as in the
originals or similar. A house number alone does not count.

Exports contain the vendor's name, but never its saved address. Any address in the invoice details
comes from the invoice. If the name comes from a register, exporters receive the note as
[`vendorSource`](#source-of-the-vendor-name), and monthly packages have it in the manifest and the report.

Each search and each selection is one request that counts towards the limits and the monthly cap.
API clients use `POST /api/company-search` with the same body as a supplier lookup.

The design follows a sample of VIES, the EU service for VAT numbers:

| Need | Decision and reason |
| --- | --- |
| Slow services | Extended. Correct answers took up to 7.9 seconds. |
| Several countries | Extended. One service covers all of them. |
| Request reference | Extended. The service only returns one for the requester's own VAT number. |
| Compared details | Extended for each country. Spain compares them, and other countries ignored the submitted name. |
| Repeated and total requests | Extended. The service throttles, and can block a server's address. |
| Older invoices | Limitation accepted. VIES confirms only the current day, so BillCraft labels version 2 VAT results as valid for the lookup date, not the invoice date. |
| Separation of organizations | Limitation accepted. A shared limit or pause can show that someone else uses the provider, but not who, or which number they checked. |
| Restart | Limitation accepted. Repeat limits use a key that changes with each start, so the database holds nothing that identifies a number. A restart resets them, but not the limits per minute. |

#### Synthetic providers

To try the fictional providers, copy
[`synthetic-trade.json`](tests/fixtures/plugins/synthetic-trade.json) and
[`synthetic-company.json`](tests/fixtures/plugins/synthetic-company.json) into a server-local
plugin source. Install them in **Settings → Plugins**, then open **Set up** on each
installed provider for the selected organization. The company provider issues a synthetic
credential grant scoped to that organization and adapter. Set a monthly cap of at least two EUR
minor units for the simulated billing. A changed package requires approval again.

[`synthetic-vat.json`](tests/fixtures/plugins/synthetic-vat.json) uses contract version 2. Valid numbers are
`ATU00000017`, `DE000000017`, `ESB00000000`, `FR00000000017` and `EL000000017`. Spain compares details with
`Example Comercio S.L.`, `Calle Ejemplo 1`, `28001`, `Madrid` and `ES-3`. Danish numbers are throttled, and
`DEOUTAGE` and `DEERROR` simulate failures.

Open **Supplier evidence** in the invoice review vendor picker. Confirm supplier details from
the invoice. Try trade number `0012` with holder `Example Trade GmbH`, or search the company
provider for `Example Register GmbH` in `Linz` to see two candidates. The company provider also
accepts company number `0017` or the fictional VAT number `ATU00000017` in their respective
namespaces. A supported identifier is checked first. After a successful empty result, you can
request a targeted name and locality lookup where supported.

Lookups send only the supplier fields required by the adapter and approved by the organization. BillCraft
displays the dated observations alongside the review and retains them only for the current response, with one
exception. If a version 2 package sets `reuse_seconds`, conclusive VAT results stay in memory for that time.
BillCraft shows them only to the same organization for the same query, with the original lookup time and a
**Check again** button. Restarting, changing the provider settings or package, and deleting the organization
or plugin clear them. They are never written to the database.

A different legal or trading name is marked for review, not as a conflict, because correct companies can be
registered under another name. Current data with uncertain applicability to an older invoice is inconclusive,
except for version 2 VAT results, which are labeled with the lookup date. A VAT result describes
registration validity separately from any respondent identity evidence. Lookups make no changes
to invoices, vendor records, assignments, payments or exports. Document-only review is always
available.

The Wasm fixtures run locally in BillCraft without external requests. For the first two, use `OUTAGE`, `ERROR` or
`TIMEOUT` as an identifier to exercise provider unavailability, service failure or timeout.
The company package simulates charges and their reconciliation. BillCraft reserves the maximum
before submission, records operation metadata for quota and spend enforcement, and blocks further
paid lookups while a charge is unresolved. Use **Reconcile pending charge** before starting
another lookup. Package updates and removal wait for pending charges of the same organization. An
organization that disabled lookups can still explicitly reconcile from the activation panel. The
accounting record excludes query values and provider evidence.

To rebuild the fixtures, install the `wasm32-unknown-unknown` target for Rust 1.93.0
and run `tests/fixtures/plugins/guests/build.sh` with that Rust toolchain.
BillCraft and plugin users consume the published manifests directly.

Portable backups include the selected documents and application settings. Supplier activation,
credentials, usage totals, and pending charges live in the instance database and are excluded from those
backups. After a portable restore, these synthetic providers start inactive. Activating them
starts with empty simulated usage totals and no access to pending lookups from the original
instance. Before enabling a live paid provider on a restored instance, BillCraft will need
to restore or reconcile its accounting state.

`runSnippet` supports `getInvoiceFromStripeUrl`, `getInvoicesFromStripeBillingPortal`, and
`getInvoicesFromChargebeePortal`. Pass the invoice or portal URL in `args.url`. Calls can appear
inside `forEach`, where arguments are resolved from the current item. An explicit `steps` array
provides the steps for that call and can read its arguments through `{{args.*}}`.

### Extraction pagination

`extractAll.pagination.behavior` defaults to `processThenPaginate`: extract the
current page, run `forEach` for its items, then advance. For selector extraction
without a whole-list `transform`, each child step uses its current row as its
selector scope, including on later pages. Script results and transformed lists do
not infer a mapping to DOM rows. Child failures and `stop` end the flow before
advancing again; enclosing row scope and the item variable are restored.

Set `behavior: "paginateThenProcess"` to collect all pages before running
`forEach`. This is useful when children navigate away from the listing, as in the
built-in Stripe portal snippet. Items from earlier pages cannot target live rows
on those pages in this mode. With the default mode, children that navigate away
must return to the listing before pagination can continue.

After a successful next-page click, `pagination.waitForSelector` waits for that
selector in the extracting document, including a targeted iframe, even inside a
nested extraction. The selector supports template values and uses the extraction's
explicit `timeout`, or 10 seconds by default. A missing selector, invalid selector, or browser error fails
extraction. Choose a selector that identifies the new page's readiness: an element
already present satisfies the wait immediately. If `waitForCondition` is also
configured, both waits must succeed before extraction continues. Without either
explicit readiness wait, the existing load/network settling applies. No readiness
wait runs when the next control is missing, hidden, disabled, or aria-disabled.
The script-pagination extension also honors `behavior` and waits for a configured
selector only when its continuation script returns true. Child steps retain their
own timeout budgets.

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

### Testing built packages

Packages with fixed endpoints cannot reach a test service in a normal BillCraft build. Build one
with the `package-test` feature to test the exact ZIP files before you publish them:

```sh
cargo build --release --no-default-features --features package-test
BILLCRAFT_TEST_ENDPOINTS='{"https://api.example.com":"http://127.0.0.1:8080"}' \
  BC_DATA_DIR="$(mktemp -d)" target/release/billcraft serve --host 127.0.0.1 --port 0
```

`BILLCRAFT_TEST_ENDPOINTS` maps the origin of an endpoint to an HTTP origin with a loopback IP
address. BillCraft keeps the path and query. Permissions, approvals, and
`BILLCRAFT_SUPPLIER_HTTPS_GRANTS` still use the address in the manifest. In this build, exporters,
suppliers, and ERP adapters can only reach mapped origins and loopback IP addresses, and email needs an SMTP
server at a loopback IP address. Other requests fail. BillCraft does not start if the map is invalid.

Requests to test services use HTTP, so this does not test TLS or the check that supplier endpoints
have public addresses. Release builds do not contain the feature and ignore the variable.

## Exporter packages

Email, Folder, and Webhook are part of BillCraft. They run from the packages in its binary, with
the same validation, sandbox, and permission checks as other exporters, and work without a network
connection. Install Paperless-ngx, sevdesk, and Lexware Office
individually under **Settings → Plugins → Exporters**. The official catalog comes from
[BillCraft Plugins](https://github.com/EckPhi/billcraft-plugins).

Use **Settings → Export** to configure destinations for the selected organization. An upgraded
installation keeps destination IDs, settings, credentials, approvals, and history. Destinations
that need an exporter display a link to it in the store. Delivery can resume after installation
when the package requests the previous scope. Review and save the destination if its scope changes.

The included exporters change only with a BillCraft update. The store lists them as "Included with
BillCraft". They cannot be installed, updated, or deleted, and update checks skip them. After a
BillCraft update, a destination needs a review only if its exporter requests different access.

The IDs `billcraft-email`, `billcraft-folder`, and `billcraft-webhook` are reserved. BillCraft
rejects any other package with one of these IDs. If one is already installed, BillCraft keeps it,
reports the conflict in the server log and the settings, and uses the included exporter for
destinations. On startup, BillCraft removes copies of the included exporters that development
builds installed from the official catalog.

An exporter package is a ZIP containing `manifest.json` and the raw `plugin.wasm`.
Its manifest has `kind: "exporter"`, `schemaVersion: 1`, `contractVersion: 1`,
`wasmAbiVersion: 1`, a stable `id`, a `name`, a release `version`, and a `wasm` object
with the module's `sha256`. It declares `fields`, an optional
`batchField` referring to a boolean field, and a `hostCapability`. Each field has a `key`,
`label`, `type`, optional `hint`, and optional `required` flag. Supported types are `text`,
`url`, `email`, `password`, `headers`, `number`, `bool`, and `folder_pattern`. The latter
uses the built-in pattern editor with folder access. Passwords, custom headers, and network
addresses are resolved by the host rather than passed as settings to the guest.
See [Wasm manifest compatibility](#wasm-manifest-compatibility) before changing the manifest format.

### Exporter Wasm ABI 1

The core module exports `memory`, `alloc(size: i32) -> i32`, and
`invoke(operation: i32, input: i32, length: i32) -> i64`. The result packs the output pointer in
the high 32 bits and the byte count in the low 32 bits. Input and output are UTF-8 JSON.
The input object holds `settings` and an ordered `documents` array with document ID, invoice ID,
type, vendor, date, amount, currency, tax amount, BillCraft filename, and effective classification.
A document can also have a [`vendorSource`](#source-of-the-vendor-name).
BillCraft attaches the matching original PDFs during host calls.

| Operation | Input | Result |
| --- | --- | --- |
| 0, validate configuration | Settings and an empty document array | A reference or an error. Host calls are denied. |
| 1, test connection | Settings and an empty document array | A reference displayed as the test message or an error. Only probes are permitted. |
| 2, deliver one | Settings and one document | A reference or an error. |
| 3, deliver batch | Settings and at least two documents | A shared reference or error, or one outcome per input document ID. |

Return `{"reference":"…"}` or `{"error":"…"}`. For per-document batch results, return
`{"documents":[{"id":"…","reference":"…"},{"id":"…","error":"…"}]}` with every ID present
exactly once. BillCraft owns selection, scheduling, and retries. The guest should report partial
delivery accurately so a retry can target failed documents.

#### Source of the vendor name

The terms of a company register can require that its data is only passed on with a credit. If the
`vendor` of a document comes from a register, the document has a `vendorSource` next to it:

```json
{"source": "…", "jurisdiction": "AT", "namespace": "…", "id": "…",
 "retrievedAt": "2026-12-30T09:15:00Z", "nameChanged": false}
```

`source` is the credit, `namespace` and `id` are the reference in the register, `retrievedAt` is the
time of the lookup, and `nameChanged` says whether the name was edited in BillCraft since then. The
field is missing for all other names, and in BillCraft versions before 2.14.0.

Pass it on if the destination has a place for it, such as a note or description, and say there if the
name was changed. Do not add it to the vendor name, because destinations match vendors by name. The
included webhook sends the same `vendorSource`, and the included email lists the sources below the invoices.

#### Tags

`classification.tags` of a document lists the tags that the invoice shows in BillCraft, each with its `name`.
Send them if the destination has tags. They are additional information, so do not fail a delivery because
of them. If the destination does not accept some of them, return a `note` next to the `reference`, for example
`{"reference":"…","note":"Sent without the tag Office"}`. BillCraft shows it with the invoice's export. A
`note` needs BillCraft 2.15.0, and results for each document of a batch cannot have one.

#### Failure codes

Every `error`, shared or per document, can have a `code` next to it. Set `minBillCraftVersion` to
`2.8.0` or later in packages that return one. Codes describe what happened. They never request a
retry.

| Code | Meaning |
| --- | --- |
| `invalid_configuration` | A setting must change first. |
| `authentication_failed` | The service rejected the credentials or their permissions. |
| `rate_limited` | The service received too many requests. |
| `service_unavailable` | The service could not be reached or is down. |
| `temporary_failure` | Another failure that may go away by itself. |
| `permanent_failure` | The service rejected the document. Unknown codes count as this one. |
| `partial_delivery` | The recipient has, or may have, a record of the document. Sending again can duplicate it. |

With `partial_delivery`, also return the `reference` of the existing record if you know it:
`{"error":"The PDF upload failed","code":"partial_delivery","reference":"…"}`. Other codes cannot
have a reference next to an error. BillCraft never sends a partial delivery again automatically,
and asks before a manual retry.

If a delivery request succeeded, or was sent without an answer, BillCraft records a possible partial
delivery when the exporter then fails without a known code, times out, or returns an invalid result.
It uses the `id` from the first successful JSON reply as the reference. After such a request, return
another code only if you know that the recipient has no record, for example when a temporary upload
succeeded but the record itself was rejected. In particular, do not map the HTTP status of a
follow-up request to a code. Leave the code out if you are not sure. Per-document errors without a
code count as ordinary failures if every request was answered, because one accepted batch can reject
some documents.

The optional import `billcraft_exporter_v1.call(input: i32, length: i32, output: i32, capacity: i32) -> i32`
takes a JSON request and copies the JSON reply into the caller's output buffer. The return value
is its length. Calls are bounded, and the same operation or HTTP endpoint can be used once per
invocation, unless the endpoint sets `maxCalls`. The sandbox exposes no WASI imports.

An invocation may use 32 MiB of linear memory, 2 MiB of input, and 25 million fuel plus 1,000
per byte of input and of host replies. A delivery has 90 seconds, and an email gets more time for large attachments.
Once a server answers with a 2xx status, a reply that breaks off still counts as delivered.

| Capability | Host requests |
| --- | --- |
| `local` | None. |
| `folder` | `folder_probe` or `folder_write`. The `directory` setting and BillCraft's resolved pattern determine the path. Existing symbolic links below that folder are followed. |
| `mail` | `mail_probe` or `mail_send`, with `subject` and `body` for the send. BillCraft renders subject variables and uses the configured `recipient` and server SMTP profile. It attaches one PDF or a ZIP of the batch. |
| `http` | `http`, with an `endpoint` name and a `json` or `multipart` body as declared by that endpoint. The reply contains `status` and `text` or an `error`. |

An `error` from any host request can have a `code` from the table above. Return it with your own
error unless you know better. A request without an answer has the code `partial_delivery`, while a
server that could not be reached has `service_unavailable`. Once a delivery request succeeded or was
not answered, every later `error` has `partial_delivery`, except after requests to `temporaryEndpoints`. The HTTP statuses 500, 502, 504 and 524 count
as no answer, because the service can have saved the document before. After a delivery request without an
answer, BillCraft records a possible partial delivery even if the exporter returns `temporary_failure` or
`service_unavailable`, because exporters built for earlier versions use these codes for such statuses.

If a request can never leave a record, such as a temporary upload that a later request uses, name its
endpoint in the manifest's top-level `temporaryEndpoints`, for example `"temporaryEndpoints": ["upload"]`.
The codes above then stay as the exporter returned them, and such a request alone does not count as a delivery.
Earlier versions of BillCraft ignore the field.

HTTP endpoints name an exact `url` or a destination `urlField`. They can append a fixed
`suffix` or, for a multipart follow-up, insert a prior response's `id` path segment using
`responseIdFrom`. GET with `body: "none"` is for probes. With `"lookup": true`, a delivery can use it too,
and the request can have a `query` object with text values, which BillCraft adds to the address. `maxCalls` (1 to 32)
allows several requests to a lookup or a `json` endpoint in one delivery. All requests to endpoints with one of these
settings share 30 seconds, or 5 in a connection test. Later ones get an `error`, so that there is time for the document. If such
an endpoint is also in `temporaryEndpoints`, its requests never lead to a partial delivery. Both settings need BillCraft 2.15.0. POST accepts `json`, `json_pdf`
(injects `pdfBase64`), `json_pdf_batch` (injects it into each object in the ordered
`documents` array), or `multipart` (takes a `field`, `filename` and optional text
`fields` and attaches the original PDF; since BillCraft 2.15.0, a list of texts repeats a field). The host supplies declared headers, including
`headersField` and `credentialField`. Users may set `Host` in their own headers. BillCraft
rejects `Content-Length`, `Transfer-Encoding`, and `Upgrade`. Redirects are disabled. Configured HTTP and HTTPS
targets may be on private networks, including a locally hosted Paperless instance.

The destination grant covers the approved target and declared operations. A package update
that changes that scope requires the organization to review and save its destination settings
before delivery resumes. Missing or incompatible packages and denied grants appear as export
failures. Installing or updating a package does not modify destination settings or history.

The [BillCraft Plugins repository](https://github.com/EckPhi/billcraft-plugins) owns the guest
sources and manifest templates of the other exporters. BillCraft refreshes its official store from the signed
`catalog.json` over HTTPS. Browsing the store and checking for updates transfer no packages.
BillCraft uses the highest release compatible with its version and the package contract and
ABI. If refresh fails, the store can browse the most recent verified index and the installed
plugins remain available.

#### Official index compatibility

BillCraft skips index entries that it does not understand and keeps reading the rest. A plugin
of an unknown `kind` is listed as incompatible and cannot be installed. If its
`minBillCraftVersion` is not met, the store shows "Requires BillCraft X or later". BillCraft
offers a release only if its version is unique within the plugin, it supports the release's
format, and the release has the expected download URL and a valid digest. Other releases of the
same plugin stay available.

BillCraft rejects the whole index if its signature is invalid, its `schemaVersion` is unsupported,
its `generation` is invalid, goes backwards, or stays the same after a change, or a plugin has an
invalid or duplicate `id` or lacks a required field. It then keeps using the last verified index. A
new installation has none, so its official store does not load.

Increase `generation` with every change to the index, including the additive ones below.

| Index change | What to publish |
| --- | --- |
| Add an optional field to the index, a plugin, or a release | Nothing else. Older versions ignore it. |
| Add a plugin kind | Set `minBillCraftVersion` on its releases to the first BillCraft release that supports the kind. |
| Add a release with a new package schema, contract, or ABI version, other release fields, or a different asset | Set `minBillCraftVersion` to the first BillCraft release that supports it. |
| Remove or rename `generation`, `plugins`, a plugin's `id`, `name`, `kind`, or `releases`, or a release's `version` or `minBillCraftVersion`, or change its type | A new index `schemaVersion`. |
| Change the meaning of an existing field | A new index `schemaVersion`. |

Every release needs a stable `version` and `minBillCraftVersion`, because older versions read them
to name the version to install. Older versions ignore new fields, so do not rely on one to restrict
a release that they can already install. Raise `minBillCraftVersion` instead.

Publish an index with a new `schemaVersion` at a new URL, and keep the current one available for
released versions. They also depend on the current index URL and publisher identity, and reject an
index larger than 2 MiB.

BillCraft downloads the selected asset and its Sigstore bundle when you install a plugin or
open an update preview. It checks the publisher and release workflow, the SHA-256 digest,
and the package identity and compatibility before installation. **Update** and
**Update all** install the listed version after the same checks. **Changes** shows the differences
first and applies exactly the package shown. BillCraft's release distributions include Cosign.
For a source build, install Cosign 3.1.6 or newer on the server's PATH for official catalog
verification. Manual imports and custom Git, HTTP, and local sources use their existing paths.

#### Included packages

The source of Email, Folder, and Webhook is in `exporters/`, and that of Local OCR in `ocr-plugins/`,
each with one manifest per package in `manifests/`. The BillCraft binary contains the packages in
`src/export/bundled/` and `src/payment/bundled/`. CI
rebuilds them and fails if they do not match the source, or if a pull request changes a package
without raising its manifest version.

After a change, raise the `version` in the manifest and rebuild the packages. The result depends
on the compiler and its host, so this needs x86-64 Linux with the Rust version from
`exporters/rust-toolchain.toml`:

```bash
python3 scripts/build_exporters.py
```

On other systems, run it in a container:

```bash
docker run --rm --platform linux/amd64 -v "$PWD:/repo" rust:1.93.0-bookworm sh -c \
  'apt-get update && apt-get install -y python3 && python3 /repo/scripts/build_exporters.py'
```

### OCR providers

An OCR provider reads payment slips and invoices for the payment review. The kind is
`ocr-provider`, and the package is a ZIP with `manifest.json` and `plugin.wasm`. Mistral, Azure,
Google and Docling are in [billcraft-plugins](https://github.com/EckPhi/billcraft-plugins). Local OCR is
[part of BillCraft](#included-packages).
BillCraft builds the setup page from the manifest. An organization uses one provider at a time.

A provider has no imports. It gets neither the PDF nor the key and cannot send anything:

1. BillCraft calls `prepare`. The provider returns the request.
2. BillCraft inserts the PDF, counts the pages against the monthly limit, and sends the request with
   the key to the address that the organization approved.
3. BillCraft calls `read` with the answer. The provider returns the text and, if it recognizes them
   itself, the fields.
4. BillCraft keeps a field only if its quote is in the text of its page and contains the value.
   Without fields, BillCraft looks for printed labels in the text.

#### Manifest

| Field | Meaning |
| --- | --- |
| `id`, `name`, `version`, `minBillCraftVersion`, `description`, `homepage` | As for other packages. `minBillCraftVersion` is at least `2.12.0`. |
| `schemaVersion`, `contractVersion`, `wasmAbiVersion` | `1` |
| `settings` | What the organization enters, described below |
| `address` | `setting` names the setting that decides where requests go. If it is a choice, `values` has the HTTPS address for each value, without a query. Otherwise, the setting is an `origin`. |
| `key` | `type` is `bearer`, `header` with the header's `name`, or `google-service-account`. `optional: true` allows requests without a key. |
| `limits` | A list of `message` and `pages` or `bytes` that a PDF can have at most, optionally only `when` settings have certain values |
| `recognizesFields` | `true` if the provider returns `fields`. The setup page then shows the invoice template. |
| `local` | `true` for a [local provider](#local-providers), which has no `address` and no `key` |
| `about` | What people should know before they send documents, such as costs |

If an update changes an address in `values`, BillCraft sends nothing until the organization approves it.

| In `settings` | Meaning |
| --- | --- |
| `id`, `label`, `hint` | The name in the requests, and the texts on the setup page |
| `type` | `text`, `choice`, or `origin` for the address of a server without a path |
| `optional`, `default` | Whether the value can be empty, and what the page suggests |
| `options` | For a choice: a list of value and label |
| `hosts` | For an origin: the allowed hosts. `*.` at the start stands for one more name. |
| `privateHttp` | For an origin: `true` also allows HTTP in local and private networks |

#### Module

The module exports `memory`, `alloc(size) -> pointer`, and `invoke(operation, pointer, size) -> i64`,
which returns the pointer in the upper and the size in the lower 32 bits. Input and
output are JSON of up to 64 MiB each. A call can use 256 MiB of memory and 30 seconds. To
report a failure, return `{"error": "..."}` without any text from the document.

**`prepare` (operation 0)** gets:

| Field | Meaning |
| --- | --- |
| `pages`, `settings` | The number of pages, and the values that the organization entered |
| `paymentFields` | Names of the fields on a payment slip |
| `invoiceFields` | Names of basic invoice fields, usually empty |
| `detailGroups` | Selected invoice fields: `name`, `rows` (the most rows, or `null` for a single group), and `fields` with `name` and `description` |
| `qrLocations` | The most QR code positions to return |

It returns:

| Field | Meaning |
| --- | --- |
| `path` | Follows the address, for example `/v1/ocr?version=1`. Optional. |
| `body` | The JSON request. Exactly one string in it must be `{{pdfDataUrl}}` or `{{pdfBase64}}`, which BillCraft replaces with the PDF. |
| `form`, `file` | Instead of `body`: a list of names and values, and the name of the field for the PDF in a multipart form |
| `check` | Optional. BillCraft first gets `path` and sends the PDF only if the answer has the values in `expect`. Otherwise, it shows `message`. |
| `operation` | Optional, if the provider returns the result later. `header` names the response header with the address of the result. It must be at the approved address, start with `path` and have the `query`. BillCraft saves it, so it never sends the PDF twice. |
| `schema` | Optional. The JSON pointer to the part of the body that says which fields to return. The setup page can show it. |

**`read` (operation 1)** gets `{"settings": ..., "response": ...}`. If the result is not ready, it returns
`{"pending": true}`, and `{"failed": "..."}` if it never will be. Otherwise, it returns:

| Field | Meaning |
| --- | --- |
| `model` | The model that read the document |
| `pages` | For each page: `page` from 1, optional `text` as plain text or Markdown, and optional `blocks` in reading order. BillCraft uses up to 20,000 blocks and ignores those of further pages. Without `fields`, it reads the blocks, and the lines of `text` for a page without blocks. |
| `uncertain` | `true` if the answer is incomplete. BillCraft then keeps the slips for review and suggests no invoice fields. |
| `fields` | The recognized fields, described below. Optional. |

A block is a line with `text` and `region`, a `table` with `rows` and `region`, or `{"break": true}` where
something is missing, so that BillCraft does not join the text around it. A row is a list of cells with
`text` (`null` if unknown), `column`, `spans` (`true` if it covers several rows or columns) and `region`.
A `region` is `[left, top, right, bottom]` from 0 to 1, or `null`.

| In `fields` | Content |
| --- | --- |
| `classification` | `ordinary_invoice`, `attached_slip`, `standalone_slip`, or `uncertain` |
| `instructions` | Each printed slip: `page`, `label` as printed, and `fields` with `state` (`value`, `blank`, `absent`, `unreadable`), `raw`, and `quote` |
| `invoice` | The basic invoice fields, each `null` or `raw`, `quote`, and `page` |
| `invoice_payments` | A list of payment details outside slips, with the same form for each field |
| `invoice_detail` | The groups from `detailGroups`, with the same form for each field |
| `qr_locations` | `page` and `region` of each visible QR code. BillCraft decodes the codes itself. |

#### Local providers

With `local: true`, BillCraft sends nothing. It reads the words on each page with Poppler, or with Tesseract if
the page is a scan, and calls only `read`. If a page has text and large images, BillCraft adds the lines that only the images contain. The provider cannot return `fields`. The `response` has `pages`, each with:

| Field | Meaning |
| --- | --- |
| `page` | The number of the page, from 1 |
| `words` | Each word with its `text`, its `region`, and the `line` that the program assigned it to, as a number |

The provider returns the lines as blocks, for example with the value of a field next to its label. BillCraft
does not count these pages against the monthly limit.
