# Automation and scanned uploads

## Terminal interface

`billcraft tui` shows the Inbox, the values of each invoice and its PDF side by side in a terminal, on
macOS, on Linux and in the Docker container. You correct, accept and ignore invoices and answer
questions with the keyboard. Press `h` for all keys.

It works with a server like the other commands: [create a key](#keys-and-their-permissions) that may change
invoices and send them to the ERP, then

```sh
billcraft profile add home --url https://billcraft.example.com --org YOUR_ORG_ID --credential-file ~/billcraft-token.txt
billcraft profile default home
billcraft tui
```

- **PDF:** iTerm2, Ghostty, kitty, WezTerm and other terminals that can show pictures show the page, with a
  frame around the number and the total. Others, such as the Terminal app of macOS, show the text of the PDF.
  `t` changes between both, `p` makes the PDF large, and `o` opens it in the program for PDFs.
- **Values from the PDF** that nobody saved yet are blue. `e` opens them for a check, and Enter saves them.
- **Accepting** asks first, because exports and ERP transfers that are set to run automatically start right away.
  Then it shows how far each transfer is. Without the `erp` scope, it only says that the invoice is accepted.
- **Limits:** the server allows it no more than any other program. An invoice with another IBAN than the one saved
  for its vendor can only be accepted in the web interface.
- **Look:** the bars and tags need a font with the rounded Powerline shapes, such as a Nerd Font, or the built-in
  Powerline glyphs of iTerm2 (Settings → Profiles → Text). `--plain` works with every font, `--no-animations` stops
  the animations, and `--theme light` or `dark` sets the colors, which otherwise follow the terminal if it reports
  its background. To keep an option, set it in `BC_TUI`, such as `export BC_TUI="plain no-animations"`.

The terminal interface is not available on Windows.

## Daily work on invoices

These commands let a script or an AI assistant with a terminal do the daily work without the web
interface. They need a [key](#keys-and-their-permissions) with the scopes `read` and `edit`, and `read` and `erp` for the
`erp` commands. Add `--json` for programs. `billcraft invoices --help` lists all options.

```sh
billcraft invoices list --status pending          # the Inbox; also accepted, ignored, all
billcraft invoices list --search acme
billcraft invoices show ID                        # values, source, tags, suggestions, questions, ERP
billcraft invoices text ID                        # the text of the PDF
billcraft invoices pdf ID --output invoice.pdf
billcraft invoices set ID --vendor Acme --number A-1 --date 2026-12-01 \
  --total 120.00 --net 100.00 --taxes 20:100.00:20.00 --currency EUR --tag "Cost center/House"
billcraft invoices set ID --discount 3% --discount-until 2026-12-12   # cash discount (Skonto)
billcraft invoices accept ID ID

billcraft questions list                          # Open Issues in the web interface
billcraft questions answer type_question:ID --type refund
billcraft questions answer same_invoice:ID --same keep-this --other OTHER_ID
billcraft questions answer ISSUE_ID --decision ignore --reason "Paid in cash"

billcraft vendors list
billcraft vendors set Acme --website acme.example
billcraft vendors set Acme --usual-payment direct_debit   # or transfer, paid, none
billcraft tags list

billcraft erp list
billcraft erp mappings                            # vendors and tags without an ERP record
billcraft erp preview ID ID                       # shows a code for each invoice that can be sent
billcraft erp send CODE CODE
billcraft erp status                              # all accepted invoices; or name some IDs
billcraft erp failed
billcraft erp retry ID
```

- To work through the Inbox, start with `invoices list --status pending`. `waits_for` says for each
  document what is missing or asked, or `review` if it only has to be checked. Warnings that need the
  PDF or older invoices are in `invoices show`.
- `invoices set` fails if the vendor or a tag does not exist. `--new-vendor` creates the vendor.
  A correction that fails halfway can leave the earlier part saved; run `invoices show`.
- `invoices accept` accepts nothing if one of the invoices has no vendor, number, date, total or
  currency, or if nobody saved how an invoice is paid (`invoices set --payment`). `missing` in `invoices show` names them,
  and `suggestions` has what BillCraft found in the PDF. For the way to pay, that is
  `detail_suggestions.details.fields.payment_method`. `--incomplete` accepts them anyway.
  `POST /api/documents/status` refuses them too, with status 422, unless the request has `"incomplete": true`.
- `invoices show` has `usual_payment` if the vendor has a usual way to pay and nobody saved one for the invoice. With
  the state `differs`, the document says something else, so read it before you set `--payment`.
- Read the warnings of `invoices show` before you accept: `price_notice` for a total much higher than usual,
  `other_iban` and `not_invoice`. An invoice that shows another IBAN than those saved for its vendor can only be
  accepted by a person in the web interface, and `invoices set --vendor` refuses it for an accepted invoice. An invoice with a price notice that a program accepted is listed under
  **Open Issues**.
- `questions answer … --same keep-this` or `keep-other` moves the other document to the trash. Only a person can
  restore it.
- **Accepting does the same as in the web interface: exports and ERP transfers that are set to run
  automatically start without another question.**
- `erp send` only takes codes from `erp preview`. A code is valid for 30 minutes and stops working
  if the invoice or the ERP settings change. Sending runs in the background, so check `erp status`.
- With several ERPs, the commands use the main one, or all of them for `mappings`, `status` and
  `failed`. Name one with `--erp`, such as `--erp Odoo`.
- `questions list` contains unpaid invoices and other payment data only if the credential also has
  the `finance` scope.

### Managing tags and tagging rules

These commands change settings. The key needs the scope `tags:change` or `rules:change`, and an administrator has to
allow it once under **Settings → Server → Programs may read and change settings**. Also give the key `read`, and `edit`
if it should find vendors by name; otherwise use their IDs.

```sh
billcraft tags group add "Cost center" --requirement warning   # or optional, error
billcraft tags add House --group "Cost center"
billcraft tags rename "Cost center/House" --name "Old house"
billcraft tags remove "Old house"                 # asks for --yes if invoices have this tag

billcraft rules list
billcraft rules add "Power for the house" --vendor Acme --pdf-text "Main Street 1" --tag "Cost center/House"
billcraft rules set "Power for the house" --name "Power" --tag "Cost center/House,Energy"
billcraft rules move Power --to 1                 # the first matching rule decides about the tag of a group
billcraft rules disable Power
billcraft rules preview --since 2026-01-01        # what the rules would change on existing invoices, and a code
billcraft rules apply CODE
```

- An invoice has to meet all conditions of a rule. `--subject` and `--pdf-text` can be given several times.
- `rules set` with a condition replaces all conditions of the rule, and `--tag` replaces all of its tags.
- A changed rule only affects new invoices. `rules preview` and `rules apply` run the rules again on existing ones. Tags
  that somebody chose stay. The code stops working if the result would be another one by then. With `--since`, invoices without a date are
  included, unless you add `--without-undated`.
- Removing a tag also takes it off rules and off invoices in the trash, which the question does not count.
- Write a value that starts with a dash as `--name=-VALUE`, and a name after `--`: `billcraft tags add -- -NAME`. If names
  of tags contain a comma, use the IDs of `tags list`.

### Managing ERP mappings, vendors and existing invoices

The key needs the scope `mappings:read` to look and `mappings:change` to change something, and the same switch of the
server as for [tags](#managing-tags-and-tagging-rules). `erp mappings` also works with these scopes.

```sh
billcraft erp mappings                            # vendors and tags without an ERP record
billcraft erp search vendor acme                  # records of the ERP with their IDs
billcraft erp map vendor Acme SUP-0001
billcraft erp map tag "Cost center/House" "House - A"
billcraft erp unmap vendor Acme
billcraft erp check                               # do the records still exist? Also shows suggestions for tags
billcraft erp exclude Private                     # invoices with this tag never go to an ERP

billcraft erp backfill start --since 2026-01-01   # checks invoices that the ERP does not have. Sends nothing
billcraft erp backfill show                       # the result, with a code for each invoice that can be sent
billcraft erp backfill send CODE CODE
billcraft erp backfill close

billcraft erp vendors                             # linked vendors that differ, each with a code
billcraft erp vendors start CODE                  # keeps the vendor the same in both from now on
billcraft erp vendors use erp CODE --field name   # the value of the ERP counts, or: use billcraft
billcraft erp vendors unlinked                    # vendors that only one side has
billcraft erp vendors add CODE                    # adds a vendor of the ERP to BillCraft
```

- Starting `erp backfill` again replaces the open check.
- `erp vendors start` comes before `erp vendors use`.
- Codes of `erp vendors` stop working as soon as the vendor changes on either side, or BillCraft restarts. Run the command
  again then.
- **Bank details stay with people.** Commands show that they differ, but not the accounts, and cannot decide about them. If a
  program adds a vendor of the ERP, a person has to confirm its bank details in BillCraft. While a decision about bank
  details is open, `erp map` and `erp unmap` refuse the vendor, so a person also has to correct a wrong link then. Findings and changes of invoices also leave out the
  accounts, unless the key has the scope `erp` as well.
- The vendor commands work with the main ERP, and only after an administrator has turned on the vendor sync.

### Managing integrations

The key needs the scope `integrations:read` to look and `integrations:change` to change something, and the same switch of
the server as for [tags](#managing-tags-and-tagging-rules).

```sh
billcraft integrations list                       # with the result of the last run
billcraft integrations plugins                    # installed plugins and their settings
billcraft integrations add "My Supplier" --username me@example.com --config region=Linz
billcraft integrations add email --name Mail --server imap.example.com --username me@example.com
billcraft integrations set Mail --mailboxes INBOX,Bills --since 2026-01-01
billcraft integrations show Mail
billcraft integrations disable Mail               # does not run with all others any more
billcraft integrations remove Mail --yes
```

- **Passwords stay with people.** A person enters them in the web interface, and commands only show that there is one.
- **While a password is saved,** a program cannot change the mail server or a setting with free text, because it can decide
  where the password is sent. Choices, numbers and switches stay possible.
- The result of a run is shown without its reason, which can repeat what a website said. A person finds it in the web
  interface.
- Check the settings before you enter a password in an integration that a program added or changed.
- `add test` adds [Test invoices](setup.md#test-invoices), with settings such as `--config count=3`. `integrations plugins` lists them as well.
- Loading choices from a website, testing a sign-in and the live browser stay in the web interface. To run an
  integration, use `billcraft collect --only ID`, which needs the scope `collect`.

### Managing plugins

The key needs the scope `plugins:read` to look and `plugins:change` to change something, and the same switch of the server
as for [tags](#managing-tags-and-tagging-rules). The commands work with the plugins of one organization.

```sh
billcraft plugins list                            # with the updates that the server knows
billcraft plugins check                           # looks for updates
billcraft plugins available                       # what the plugin sources offer
billcraft plugins install "My Supplier"           # add --source if several sources have it
billcraft plugins update "My Supplier"
billcraft plugins remove "My Supplier" --yes
```

- **Approvals stay with people.** An updated ERP plugin or data provider, and an exporter that needs new access, pauses until
  a person approves it in the web interface. Keys of plugins and accepting the terms of a service stay there too, so a
  plugin with such terms cannot be installed by command.
- A plugin that somebody wrote, edited or added by its address has `"managed": false`. Only an administrator can change it,
  in the web interface. This also applies to a plugin with an ERP connection when you remove it.
- An update of a collector is refused if its steps name a website that the installed version does not. A person who may
  approve plugins installs it in the web interface.
- Sources other than BillCraft Plugins tell only the ID and the file of a plugin, so install those by one of them.
- `check` needs `plugins:change` for plugins from other sources than BillCraft Plugins. `problems` names every plugin that
  could not be checked, and a version that needs a newer BillCraft.
- Plugin sources stay in the web interface.
- `remove` fails while an integration or a destination uses the plugin.

### Managing organizations

The key needs the scope `organizations:read` to look and `organizations:change` to change something, and the same switch
of the server as for [tags](#managing-tags-and-tagging-rules).

```sh
billcraft organizations list
billcraft organizations set Acme --timezone Europe/Vienna --skip-before 2026-01-01
billcraft organizations set Acme --price-notice 30
billcraft organizations add "Acme Rentals" --vat-id ATU12345678
```

- The command changes what the key sees: the organization of the key, or all organizations of its owner.
- `organizations add` needs a key for all organizations. Add a profile with the new ID to work in the new organization.
- Deleting an organization and the names of exported files stay in the web interface.

### Creating a backup

`billcraft backups create` writes a [backup](setup.md#scheduled-backups) into the backup folder of the server and waits up to
90 seconds for it. `billcraft backups show` shows the last one and the schedule. Both need the scope `backups:create`, which
only administrators can give to a key.

- An administrator has to choose the folder first, under **Settings → Backup & Restore**.
- The backup contains all organizations, and it counts as one of the backups to keep, so the oldest one can be removed.
  Don't create them in a loop.
- After a server was restored from a backup, backups are paused until an administrator saves the settings there again.
- Downloading and restoring a backup, and changing the schedule, stay in the web interface. The commands show neither the
  folder nor the reason of a failure, which can name an invoice.

### Viewing the server settings

`billcraft server show` needs the scope `server:read`, which only administrators can give to a key. It shows the version,
the schedule for collecting, the mail server, the backup schedule and whether programs may manage settings, without
passwords, tokens or folders. Changing these settings stays in the web interface.

### States in the ERP

`erp status` says for each ERP where an invoice stands, as far as BillCraft knows it. It does not ask
the ERP again; `checked_at` is the time of the last look.

- `state` is `not_sent`, `sending`, `stopped`, `draft`, `posted`, `cancelled` or `deleted`.
- `settlement` of a posted invoice is `open`, `partly_settled`, `settled` or `overpaid`, according to the
  ERP. Credit notes and write-offs also settle an invoice, so this is no proof of a payment. It is
  `null` if the ERP does not say it.
- `bank` is what the bookings prove: `status` is `paid`, `partial`, `unpaid`, `unknown` and so on, as in the
  [read API](#read-api-for-invoices-and-payments). It needs the `finance` scope as well, and a bank
  account connected to the main ERP. Otherwise `bank` is `null`, and `bank_data` says why:
  `not_permitted` or `not_connected`. It is also `null` for an invoice without a record in the main ERP.

These commands cannot change settings, bank details of vendors, or how a
vendor's invoices are accepted. They cannot delete anything for good. Answers that say a person checked
the ERP stay in the web interface as well.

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

More commands cover the [daily work on invoices](#daily-work-on-invoices).

`invoices upload` uses scanned-PDF intake. `--metadata` takes a JSON file with any of `vendor`,
`invoice_id`, `date` (`YYYY-MM-DD`), `amount`, and `currency` (e.g. `EUR`). Export is opt-in:
a scan is exported only with `--auto-export` *and* complete metadata; otherwise it waits in the
Inbox. `collect` starts the server's configured integrations, and newly collected documents follow
the export destinations configured on the server, just like collection started from the web
interface. The older top-level `billcraft upload PDF` still works but is deprecated.

BillCraft shows the `profile add` command with the ID of the organization after you create a key. Use `profile add ... --replace` to update a profile and `profile remove NAME` to remove one.
An explicit `--profile NAME` takes precedence over the configured default. Unknown profiles,
missing defaults, and unreachable servers fail without falling back to another server or Local.
Desktop `--instance` and `BC_INSTANCE_URL` retain their existing behavior.

Profiles contain URL, organization, and optional credential-source references, never token values.
The configuration file is `~/Library/Application Support/BillCraft/cli-profiles.json` on macOS,
`$XDG_CONFIG_HOME/billcraft/cli-profiles.json` (default `~/.config/billcraft/cli-profiles.json`) on Linux,
and `%APPDATA%/BillCraft/cli-profiles.json` on Windows. Set `BC_CLI_CONFIG` to select another file.

### Keys and their permissions

A key belongs to a person. Click your name at the bottom of the sidebar, and choose **New key**. A key works in one
organization, or in all that you see, including new ones. You can change its permissions later without a new key.

| In the dialog | Scope | Permits |
| --- | --- | --- |
| Invoices and vendors: Read | `read` | Invoice/document lists (with tag assignments), the tag catalogue for resolving tag names, PDFs and ZIPs, safe integration summaries, and sanitized collection status/history |
| Invoices and vendors: Change | `edit` | Correct, tag, accept and ignore invoices, answer open questions, and read and change vendors without their bank details. Needs `read` |
| Add PDFs | `upload` | PDF import/scan upload, including the existing authenticated `auto_export=true` scan behavior |
| Collect invoices | `collect` | Start and stop collection, and follow its sanitized collection status/history (`billcraft status`) |
| ERP transfers | `erp` | Read the ERP mappings and transfer states, preview invoices, send them, and retry or cancel a waiting transfer. Needs `read` |
| Payment data | `finance` | The [read API for invoices and payments](#read-api-for-invoices-and-payments): amounts, tags, service periods and payment status, without files or bank details |
| Notices from the ERP | `notify` | Tell BillCraft that something changed in the ERP (`POST /api/erp-changes`). It returns no data. See [Notifications from the ERP](financial-integrations.md#notifications-from-the-erp) |
| Tags: Change | `tags:change` | Create, rename and delete tags and their groups |
| Tagging rules: Read | `rules:read` | Read the tagging rules, and all tags and groups, with how many invoices have them |
| Tagging rules: Change | `rules:change` | Create, change, order and delete tagging rules, and apply them to existing invoices |
| ERP mappings and sync: Read | `mappings:read` | Read the mappings, open decisions and the vendor sync, without bank details of vendors |
| ERP mappings and sync: Change | `mappings:change` | Map vendors and tags, send existing invoices, and decide about differences with ERP vendors, except for bank details |
| Integrations: Read | `integrations:read` | Read the settings of integrations without passwords, with the result of the last run, and the installed plugins with their settings |
| Integrations: Change | `integrations:change` | Add, change and remove [integrations](#managing-integrations), but not their passwords |
| Plugins: Read | `plugins:read` | Read the installed plugins, their updates, and what the plugin sources offer |
| Plugins: Change | `plugins:change` | Install, update and remove [plugins](#managing-plugins) from these sources, but not approve what they send |
| Organizations: Read | `organizations:read` | Read the settings of organizations, such as the time zone |
| Organizations: Change | `organizations:change` | Change these settings, and add organizations if the key works in all of them |
| Backups: Create | `backups:create` | Start a [backup](#creating-a-backup) on the server and see whether it worked. It cannot be read or restored |
| Plugin development (MCP) | `plugins:develop` | Use the [MCP tools for plugins](plugin-mcp.md), which also control the browser that collects. Only for a key that works in all organizations. It reaches signed-in pages and plugins that use saved passwords |
| Server settings: Read | `server:read` | Read the [server settings](#viewing-the-server-settings) without passwords |

- **Never more than its owner.** Every request checks the role, the rights and the organizations of the person again.
  Editors can give a key everything except notices from the ERP, and settings only if they have the
  [right to change them](setup.md#people-and-roles) themselves. Read-only people can give it only what reads. Checking
  `billcraft erp failed` needs the key of an administrator, or of an editor who may read ERP mappings and sync.
  If someone is removed, their keys stop working. The keys of an administrator without a
  [passkey or codes](setup.md#passkeys-and-codes) wait until they have one again.
- **Settings need the switch of the server.** Scopes with a colon only work while an administrator has turned on
  **Settings → Server → Programs may read and change settings**. It is off by default. Turning it off stops them at once,
  and the daily work on invoices goes on.
- **Only in the web interface:** passwords and keys, bank details, people, and approving what a plugin may do.
- **Lost key:** remove it. Administrators see the keys of everyone under **Settings → Server** and can remove any. A new
  password does not end the keys of a person.
- **Keys from before BillCraft 2.17.0** have no owner. They keep their rights, including reading tagging rules with `read`,
  and get no new ones. To change one, create a new key and remove the old one.

Lists for the `read` scope mark invoices of the [Test invoices](setup.md#test-invoices) integration with
`"test": true`. The `finance` API leaves them out unless the integration allows exports.

Scopes are independent: finance, upload, collect and notify do not imply read, and read does not imply finance. Only `edit` and `erp`
cannot be given without `read`. Credentials cannot manage other credentials or integration secrets, approve plugins, use live browsers (except with `plugins:develop`), or download and restore backups, and only `edit` changes documents.
Collection submission returns a run ID immediately; it does not wait for completion. `ready` is
the CLI default, and bearer-driven runs never wait for interactive browser sign-in. Collection is
still serialized server-wide; another organization's active run can make submission report busy.

**Create and download** downloads the secret once as `billcraft-token.txt`, outside JSON output.
The server stores only its hash. Move it to protected storage and run `chmod 600` before CLI use.
After you remove a key, its requests fail immediately, including after a server restart. Portable backups exclude API credentials even when saved
integration credentials are included; provision new API credentials after restoring a backup.
Managing keys requires a person who signed in. The API is `GET/POST /api/account/keys` and
`PUT/DELETE /api/account/keys/{id}` for the own keys, and `GET /api/credentials` and `DELETE /api/credentials/{id}` for
administrators. Mutations require `X-BillCraft-Admin: 1`. Creating and changing accept `label`, `org_id` (`null` for all
organizations) and `scopes` as JSON. Creating returns a non-cacheable file attachment, while listing returns public metadata
only. `POST /api/credentials` still works for administrators, and the key then belongs to them.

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
| `invoices show`, `invoices set` | `invoice`, `tags` (names), `missing` (values that `accept` needs), `details`, `reading` (state of the recognition), `suggestions`, `detail_suggestions`, `field_sources`, `erp`: `null` without the `erp` scope, or the entry of `erp status` |
| `invoices text`, `invoices pdf` | `id`, and `status`, `text` or `file`, `bytes` |
| `invoices accept`, `ignore`, `reopen` | `changed`, `documents: [{id, status}]`, `same_invoice`: documents that wait for that question |
| `questions list` | `questions: [{id, kind, detail, document, vendor, invoice_number, state, …}]` |
| `vendors list`, `tags list` | `vendors`; `tags` (with `label`, such as `Cost center/House`) and `groups` |
| `tags add`, `rename`, `tags group add`, `set` | `tag` or `group` as saved |
| `tags remove` | `removed`: its ID, `invoices` that had it, `disabled_rules`: names of the rules left without a tag |
| `tags group remove`, `rules remove` | `removed`: the ID |
| `rules list` | `rules`, each with `position`, `conditions`, `summary` (the conditions in words), `tags` (IDs) and `tag_labels` |
| `rules add`, `set`, `enable`, `disable`, `move` | `rule` as saved; for `move`, `rule_id` and `position` |
| `erp search` | `erp`, `records: [{id, label, detail, url}]`, `more` |
| `erp map`, `unmap`, `exclude`, `include` | the changed mapping: `id`, `name` and `target` or `excluded` |
| `erp check` | `mappings: [{kind, id, name, status, records}]`, where `status` is `mapped`, `unmapped`, `deleted`, `regrouped`, `suggested`, `ambiguous` or `unsupported` |
| `erp backfill start`, `show` | `backfill`: `null`, or `pending` and `rows: [{document, vendor, invoice_number, code, preview, message}]` |
| `erp backfill send`, `close` | `queued` and `changed`; `closed` |
| `erp vendors`, `start`, `use` | `vendors: [{vendor, name, record, condition, code, details: [{field, billcraft, erp, step}], …}]`, `unlinked`: how many have no link, `changed`: how many could not be started |
| `erp vendors unlinked`, `add` | `billcraft`, `erp` (with `code`), `more`; `added` and `record` |
| `erp refresh`, `server show` | `linked`: how many invoices; `settings` |
| `integrations list`, `show` | `integrations`; `integration`, and `settings` of its plugin: `[{setting, type, title, required, options, …}]` |
| `integrations add`, `set`, `enable`, `disable`, `remove` | `integration` as saved; `removed`: the ID |
| `integrations plugins` | `plugins: [{id, name, homepage, settings}]` |
| `plugins list`, `check` | `plugins: [{id, package, name, kind, version, update, included, edited, managed, source}]`, `problems` |
| `plugins available` | `plugins: [{id, name, kind, version, incompatibility, source, …}]`, `problems`: sources that could not be read or refreshed |
| `plugins install`, `update`, `remove` | `plugin` as saved, for `update` with `updated`; `removed`: the ID |
| `organizations list`, `add`, `set` | `organizations`; `organization` as saved |
| `backups create` | `finished` (`false` if it still runs after 90 seconds) and `backup`: `null` or `{name, at, size}` |
| `backups show` | `backups`: `running`, `last`, `next`, `failed` (`null` or `{at, attempts}`) and `settings` |
| `rules preview`, `apply` | `code` (`null` after `apply`) and `report`: `invoices`, `effective_changed`, `overrides_kept`, `undecided`, `listed`, … |
| `erp list`, `mappings` | `connections`; `mappings: [{erp, kind, name, missing, target, …}]` |
| `erp preview` | `erp`, `invoices: [{id, status, findings, code, transfer_issue, …}]`, `stopped`: why later invoices are missing, or `null` |
| `erp send`, `status`, `failed` | `transfers`; `bank_data` and `invoices` (see [States in the ERP](#states-in-the-erp)); `problems: [{erp, problem, entry}]` |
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
| 6 | `conflict` | A collection or a backup is already running on the server (409), retry later; or the invoice, question or preview changed in the meantime, read it again |
| 7 | `network` | Server unreachable or timed out |
| 8 | `server` | Server error, redirect, or unreadable response |

Error messages never include credential values. The commands for the daily work repeat the short
reason that BillCraft gives for a refusal; the others never include anything from the response.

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
Authorization header. It never echoes credential values. `--json` writes
operation data or a sanitized error object to stdout; failures have a nonzero exit status.
`invoices list` follows the server's pagination and returns every invoice as `{"total", "invoices"}`.

For a key of one organization, `X-Org`, if present, must match; omitted headers use that organization. A key for all
organizations needs `X-Org` in every request. Foreign object IDs and mixed-organization batches are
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
| `shares` | Only for an invoice that is divided among several tags: its `group`, and `parts` with `tag`, `percent`, `total` and `net` for each. Add up these instead of `total` if you need the costs of one building |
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
