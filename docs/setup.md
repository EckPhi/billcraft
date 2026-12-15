# Setup and maintenance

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

### Container logs and plugin registries

Follow the server logs while selecting a plugin store or clicking **Refresh catalog**:

```sh
docker compose logs --follow --tail=100 billcraft
# For a container started without Compose:
docker logs --follow --tail=100 billcraft
```

Registry fetches write JSON records to stderr, captured by Docker without extra logging settings.
`plugin_catalog_started` identifies the source and registry URL. `plugin_catalog_completed` reports
the plugin count, incompatible count, and elapsed milliseconds. `plugin_catalog_failed` includes
the full error chain; `plugin_catalog_file_failed` identifies an individual plugin that could not
be read. Git failures identify the operation (`clone`, `ls-tree`, or `show`), exit
status and stderr; stalled Git operations time out after 45 seconds. These records distinguish
missing Git, DNS/network or certificate errors, and repositories without a `plugins/` directory.

The image includes Git and CA certificates. Check connectivity from the container itself when
investigating hosted failures. Git registry fetching uses an isolated environment; host Git
configuration and proxy/custom certificate environment variables are not inherited by its Git
process. A successful fetch on your workstation therefore does not establish container connectivity.

For directly hosted JSON files, choose **HTTP(S) directory** in **Settings → Plugins → Manage
sources** and enter the directory-index URL, for example `https://plugins.example.com/plugins/`.
That source uses ordinary HTTP(S) requests for listing, installation and updates, with a 20-second
request timeout. Enable directory listing on the HTTP server and serve the plugin files directly;
a Git repository's web interface is not a directory index. HTTP source failures use the same
catalog log events above and include HTTP status codes or connection/timeout errors.

## Browser sign-in and organizations

Signing in yourself: on the server the website browser runs as a real window on a virtual
screen. While an integration waits for you, the **Collect** page shows that window live (noVNC): click,
type, paste and scroll as on your own computer, also for pop-ups, captchas and two-factor prompts, then
press **I'm signed in**. It only goes through BillCraft's own (password-protected) address; set
`BC_VNC=0` to switch it off and use the simpler picture view.

Use password sign-in and, when requested, a one-time code. The collection browser
reports passkeys as unavailable and rejects passkey requests without opening a native
dialog, so websites such as Amazon can offer their other sign-in methods.

Several organizations: use the organization switcher at the top of the sidebar, or
**Manage organizations**. Each one has its own invoices, vendors, integrations, tags and exports.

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

## Settings by environment variable

To disable the web password, set `BC_PASSWORD` to an empty string (`BC_PASSWORD: ""`
in Docker Compose) and recreate the container. Anyone who can reach the server can then
use the web interface.

| Variable | Meaning |
|---|---|
| `BC_PASSWORD` / `BC_PASSWORD_FILE` | Password for the web interface. An explicitly empty `BC_PASSWORD` disables protection, even if `BC_PASSWORD_FILE` is set. When `BC_PASSWORD` is unset, the password file is used. Restart the server after changing this. |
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

### Mistral payment slip recognition

Payment slip recognition uses **Mistral OCR 4.1** (`mistral-ocr-4-1`) for printed text,
layout and structured suggestions. It is off by default and separate from local PDF text
extraction and tagging. Local Poppler/Tesseract behavior continues when it is off.

Set a server environment variable containing the Mistral API key, for example
`BC_MISTRAL_ACME_KEY`, and restart BillCraft. In **Settings → General → Payment slip
recognition**, choose the variable's name, select the EU or global Mistral endpoint, and
enable recognition for the current organization. Use a separate key reference per
organization. The value is read from the server environment and is never stored in app
settings, document metadata, or portable backups. In Docker, pass the variable into the
container; desktop launches must inherit it too.

Enabling recognition sends **new PDFs** to the selected endpoint. Existing PDFs are sent
only when **Analyze payment details** is pressed in their preview. Documents remain on
this server as well. Choose the endpoint according to your organization's processing policy;
retention and any zero-data-retention agreement are controlled by your Mistral account,
not by this toggle. Disabling recognition stops new processing; already submitted requests
cannot be recalled. Provider configuration changes discard in-flight results.

Limits: PDF only, 20 MiB, 20 pages, one analysis at a time, 90-second HTTP timeout and
240-second overall deadline. Source previews and local QR decoding need Poppler
(`pdfinfo`, `pdftoppm`), found through the existing `BC_PDF_TOOLS_DIR` mechanism.
QR decoding supports EPC/SEPA BCD/SCT versions 001 and 002; other QR formats are flagged
for review without interpreting payment values. Unsupported image uploads still require
conversion to PDF before intake.

Interrupted, timed-out, rate-limited or failed hosted requests are not automatically
resubmitted: their billing outcome can be uncertain. The preview shows the failure and
allows an explicit retry. The persisted job cache includes organization, PDF checksum,
provider/model/configuration and extraction version. Duplicate intake does not submit the
same job again. Enabling does not backfill the archive.

See [payment review](payment-review.md) for user-facing behavior and validation limits.
