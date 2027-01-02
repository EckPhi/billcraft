# Setup and maintenance

## Run it on a VPS with Docker

1. Copy this folder to the server.
2. Open `docker-compose.yml` and change `BC_PASSWORD` to a password of your own.
3. Start it:

   ```
   docker compose up -d --build
   ```

4. Open `http://<your-server>:8080`, enter that password and create your own administrator sign-in.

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
be read. `plugin_catalog_releases_skipped` lists releases in the official index that this BillCraft
version should support but cannot install, with the reason for each. Git failures identify the operation (`clone`, `ls-tree`, or `show`), exit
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
**Collect** shows the runs of the selected organization. Administrators can switch to **All organizations**
there, and get a notice when an integration of another organization needs a sign-in.

## People and roles

The server password (`BC_PASSWORD`) only creates the first administrator. Enter it, choose your own name and password,
and set up a [second step](#passkeys-and-codes). From then on you sign in with your name, and the server password no
longer works. An installation from before BillCraft 2.16.0 that only used the server password asks for this once, after
the update. Nothing else changes, and collecting and keys of programs go on. To give more people access,
open **Settings → People**. Each person gets a name, a password with at least 10 characters and one role:

| Role | Can do |
| --- | --- |
| Administrator | Everything in all organizations, including all settings, people and backups. Needs a [second step](#passkeys-and-codes) |
| Editor | See, upload, review, edit, tag, delete, export and send invoices to the ERP, edit vendors, start collecting |
| Read only | See invoices, vendors, payment status and open issues, and download PDFs |

For editors and read-only people, choose the organizations that they see, or all of them, including new ones.
A change counts at once, also for people who are signed in. Editors can start collecting, but only
administrators, and editors with the right to change integrations, can sign in to a website or answer a question of an
integration while it runs. These editors see the browser of their own integrations, not the whole screen of the server,
so an administrator has to sign in where a website opens a pop-up or a new tab for it.
An administrator can also give an editor **rights to settings**, one by one:

| Setting | Read | Change |
| --- | --- | --- |
| Tags | Every editor | Create, rename and delete tags and their groups |
| Tagging rules | Every editor | Create, change, order and delete rules, and apply them to existing invoices |
| ERP mappings and sync | The mappings, open decisions and the vendor sync | Map vendors and tags, send existing invoices, decide about differences with ERP vendors |
| Organizations | The settings of their organizations | Change these settings, and add organizations. Whoever adds one sees it. |
| Integrations | Their settings without passwords, and the logs of their runs | Add, change and remove them, including their sign-in data, and sign in to a website in the live browser |
| Plugins | The installed plugins, their updates, and what the plugin sources offer | Install, update and delete plugins from these sources. **Change + approve** is a level of its own, see below |

Whoever can change an integration can also use its saved sign-in: after signing in, the live browser shows the supplier
account. They also choose the mail server that BillCraft connects to, and with some plugins the website that it opens and signs
in to, which can be in the server's own network. So give this right only to people you trust with both.

With **Change + approve** for plugins, an editor also decides which data plugins send to other services. They can set up data
providers and text recognition with their keys, and approve an ERP plugin again after an update. Without this level,
an updated ERP plugin or data provider pauses until somebody approves it, and an update of a collector is refused if its
steps name a website that the installed version does not. Some things about plugins stay with administrators:

- plugin sources, adding a plugin by its address, and writing, editing, resetting and copying one. An editor cannot update
  or delete such a plugin either, because no source has it.
- choosing another environment variable of the server for the key of text recognition.
- the ERP connection itself, and deleting a plugin that has one.
- export destinations, including new access that an updated exporter asks for.

Rights to settings apply only in the organizations of the person. People, server settings, backups, export destinations,
notifications, bank data, ERP connections and deleting an organization stay with administrators.
People change their own password by clicking their name at the bottom of the sidebar.

A server with people always asks for a sign-in, even if you remove the server password.

If no administrator can sign in any more, set `BC_PASSWORD_RESCUE=1` next to `BC_PASSWORD` and recreate the container.
Leave the name empty, enter the server password and create another administrator under a new name. With it, open
**Settings → People**: choose **Lost device** for someone who lost their passkey or codes, and set a new password for
someone who forgot it. Then remove the setting and recreate the container again.

Backups contain no people. Set `BC_PASSWORD` before you start a server with a restored folder, because without people
and without that password everyone can open it. Then add the people again.
The window of the desktop app needs no sign-in for its local data, unless its data folder contains people. To give programs access, use
[keys](automation.md#keys-and-their-permissions). Each person creates their own, and a key never gets more than its owner.

### Staying signed in

With **Stay signed in** on the sign-in page or in the desktop app, people stay signed in on that device, also after a restart of the browser or
the server, until they have not used it for 90 days. After a year, they sign in again in any case. Without it, the browser
forgets the sign-in when it closes, and the server ends it after a day without use. The popup of the desktop app always
stays signed in.

**Your account → Signed-in devices** lists where a person is signed in, and signs out one device or all others. A new
password and every removed passkey or changed code setting also sign out the person's other devices, and removing a person
signs them out everywhere. The server password is never remembered after a restart of the server.

### Passkeys and codes

People add these on the same page as their password. Each change asks for the password again.

- **Passkeys** sign in with a fingerprint, face or PIN, without a name and password. They need an address with HTTPS
  and a name, such as `https://billcraft.example.com`, or `http://localhost`. A passkey belongs to the address where
  it was added, so add a new one if the address changes. The window of the desktop app may not offer passkeys.
- **Codes** from an authenticator app are asked for after the password. Each code works once, and the clock of the
  server has to be right. BillCraft shows ten recovery codes when codes are turned on. Each replaces one code from the
  app if the phone is lost.

**Administrators** need one of the two. Without one, they can only set it up after they entered their password,
and nothing else. This also applies to administrators from before BillCraft 2.16.0 and to people who become one.
An administrator with a passkey and no codes cannot sign in with the password, so it is best to set up both.
Codes work on every address, also without HTTPS. If BillCraft [encrypts credentials](#encrypt-saved-credentials), its
key must be readable before someone can turn on codes.

**Before you update to 2.16.0:** if an administrator has a passkey and no codes, turn on codes first, unless the passkey
works on the address that they use. The password alone no longer signs them in. If you use the server password and another
administrator already has a passkey or codes, create your own administrator sign-in first.

For editors and read-only people, both are optional. Their password still signs in beside a passkey, so they turn on
codes too if a password alone should not be enough. If they lost their passkey, they sign in with their password and remove it.

If someone lost their phone and the recovery codes, or an administrator lost their only passkey, another administrator
chooses **Lost device** under **Settings → People**. Then the password alone signs in again, and an administrator sets
up a new second step. Without another administrator, use `BC_PASSWORD_RESCUE` (see above).

After five wrong passwords or codes for one name, BillCraft waits before it checks the next one. Someone who keeps
guessing can hold up sign-ins with that person's password, but not with their passkey. The secrets of the authenticator
apps are [encrypted](#encrypt-saved-credentials) like other credentials. Without the encryption key, only passkeys and
recovery codes work. If the key is lost for good, an administrator chooses **Lost device**.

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
servers and choose the default at startup. **Add server** opens a popup that checks the address and
signs you in, with a code if you use codes. The selector switches between servers
and **Local**. Selecting Local starts local services on demand. An unavailable
saved default falls back to Local and shows an error; select that server again to retry.
An explicit `--instance` (or `BC_INSTANCE_URL`) override never starts local services
unless you select Local. Use **Reload** to retry an unavailable override.

If a sign-in ends, for example because you signed the app out on another device, the same popup asks for it again. It
keeps the sign-in and not your password, in the embedded browser. To use the sign-in page of the server instead, for
example for a passkey, which the window may not offer, choose **Use the server’s own page** for a new server, or close
the popup for a saved one. Servers before 2.18.0 always show their own page.

**Locking the app:** on a Mac with a password and on Windows with Windows Hello, the popup also offers to ask who is
there at each start: Touch ID or the Mac password, or your face, finger or PIN. Change it later under **Instances**. A
locked app connects to no server, and with **Local** it collects nothing until you unlock it. The lock keeps other people
at your computer out. It does not encrypt the data and the sign-in, which programs of your computer account can read.
Linux has no lock.

Downloads ask where to save files. On Windows, they go to the Downloads folder.
Servers behind a path prefix are supported when the reverse proxy strips that prefix
before forwarding requests (for example `https://example.com/billcraft/`).

Existing named instances and the legacy saved remote URL are retained. The old
**Enable browser links and local web interface** setting is superseded: a local
window always needs its server. `--no-local-web`, `BC_NO_LOCAL_WEB=1`, and the old
native `--screenshot` flag now return an explanatory error. Use `--instance` for a
remote-only window and browser screenshot tools for captures.

### BillCraft in the terminal

The desktop app is also the [command line tool](automation.md#automation-cli-profiles-and-credentials). To use it as
`billcraft` in a terminal, choose **>_** in the window bar.

- **macOS and Linux:** **Add command** makes a link to the app, `/usr/local/bin/billcraft` on macOS and
  `~/.local/bin/billcraft` on Linux. macOS asks for an administrator's password if the folder needs it. Some Linux
  systems do not search `~/.local/bin`; add it to the `PATH` of your shell then.
  - The link stays valid if an update replaces the app in the same place. If the app is somewhere else, open the panel
    again and choose **Use this app**.
  - BillCraft never replaces a program with that name. If there is a link to something else, the panel shows where it
    leads before you replace it.
  - Choose **Remove command** before you delete the app.
- **Windows:** the panel shows the folder of BillCraft and opens the window of Windows for environment variables. Under
  the user variables, choose **Path → Edit → New** and paste the folder. Then open a new terminal. Remove the
  folder there again if you uninstall BillCraft.

`billcraft` without a command opens the window. To work with the invoices of the desktop app or a server, create a key
and [add a profile](automation.md#automation-cli-profiles-and-credentials) first.

### New versions

BillCraft looks on GitHub for a new stable release shortly after it starts and then once a day. The desktop
app shows **Version … available** in its window bar, with the release notes and a download link.
A server shows it at the bottom of the sidebar, without a download. BillCraft never installs a new
version by itself. The notice in the window bar is about the app, not about a server you connect to.

A build of `main` already has the number of the next version. It therefore shows no notice when that version
is released, only for the one after it. Docker images with a version tag, such as `2.13.0`, don't have this limit.

To stop looking, turn off **Settings → Server → Check for new versions**. In the desktop app, choose
**Local** first, because each server has its own setting.

### Windows

`BillCraft-Windows-x86_64.exe` installs BillCraft for the signed-in user, without administrator rights, on
64-bit Windows 10 (1809 or later) and Windows 11. The installer has no paid signature, so Windows can show
**Windows protected your PC**. Choose **More info → Run anyway**.

To update, run the installer of the new version. It offers to close BillCraft first. Invoices and settings are in
`%APPDATA%\BillCraft`. Updating and uninstalling keep that folder.

- The window needs Microsoft Edge WebView2, which is part of Windows 11 and of most Windows 10 installations.
  The installer offers the download page if it is missing.
- Website integrations use Chrome, or Microsoft Edge if Chrome is not installed.
- To read text in PDFs and scans, install
  [Poppler and Tesseract](tagging.md#pdf-text-for-tagging-rules-and-search).

The commands in this guide also work in a terminal, with
`%LOCALAPPDATA%\Programs\BillCraft\billcraft.exe`, or as `billcraft` after [adding the folder](#billcraft-in-the-terminal). A terminal does not wait for BillCraft, because it is an app
with a window, and closing the terminal does not close the window. In PowerShell, add `| Out-Host` to wait for a command. `--credential-file` works only on
macOS and Linux; use an environment variable for the API token.

Source builds need the Visual Studio C++ build tools and CMake. `scripts/package-windows.ps1` builds the
installer with [Inno Setup 6](https://jrsoftware.org/isinfo.php).

### Linux desktop dependencies

Source builds require CMake and a C++ compiler for the bundled ZXing QR decoder.
Linux desktop builds also require GTK 3 and WebKitGTK 4.1. On Ubuntu 24.04:

```sh
sudo apt-get install cmake g++ libgtk-3-dev libwebkit2gtk-4.1-dev libxdo-dev
cargo build --release
```

Running the Linux desktop release requires `libgtk-3-0t64`, `libwebkit2gtk-4.1-0`,
and `libxdo3`. Server/Docker builds use `cargo build --release --no-default-features`
and do not need desktop libraries. macOS uses the system WebKit framework.

## Build versions

To publish a release, open [Actions → Release](https://github.com/EckPhi/billcraft/actions/workflows/release.yml),
choose **Run workflow** and leave the version empty to release `main` with the version in `Cargo.toml`.
Enter a version for a patch release or a prerelease. The workflow needs a passed CI run on `main`
and waits up to an hour if CI is still running. Changes merged during the wait are not part of the release.
To include them, cancel the waiting run and start a new one.
It creates the tag and starts CI for it. If a job fails there, re-run the failed jobs of that CI run.

You can also push a release tag such as `v1.2.3` or `v1.2.3-rc.1` yourself. When CI passes, the macOS ARM64 disk image,
the Windows installer and the Linux x86-64 archive are available under [GitHub Releases](https://github.com/EckPhi/billcraft/releases).
Tags such as `v1.2.3-rc.1` are published as prereleases. When installing the Linux archive,
keep `billcraft-cosign` alongside `billcraft` so the app can verify the official plugin catalog.
The version appears in `billcraft --version` and the web interface. Local builds use the version in
`Cargo.toml` unless `BILLCRAFT_RELEASE_TAG` is set.

After a release is published, CI sets the next minor version in `Cargo.toml` and `Cargo.lock` on
`main`. For example, `v2.25.0` changes the version to `2.26.0`. Drafts and prereleases do not
change it, and CI never lowers a version that is already higher.

### Test builds from main

Every push to `main` that passes CI is published as a prerelease such as `v2.13.0-dev.412`: the next
version, followed by the number of the CI run. It has the same downloads as a release, and the Docker
image has the same version as its tag. A test build is always lower than the release it leads to.
BillCraft never offers test builds as a new version, and they do not limit which version you can
release. Plugins that need the next version can be installed in them.

CI keeps the ten newest test builds on GitHub and deletes older ones with their tags. Their Docker
images stay available.

A newer build can upgrade the data folder, and an older version cannot open it afterwards. Use test
builds with their own data folder.

After publishing, CI starts the *Update BillCraft* workflow of the
[Runtipi store](https://github.com/EckPhi/mistborn-store). This needs the repository secret
`MISTBORN_STORE_TOKEN`: a fine-grained token for only that repository, with read and write access
to Actions. Without it, the store finds new builds itself every hour.

### Plugins that are not installed

The settings of an organization can need a plugin that is not installed, for example after you
restore a backup without credentials. BillCraft then keeps the settings:

- **Settings → Plugins** lists these plugins first, with the integrations and destinations that use
  them, and installs them if one of your plugin sources has them.
- **Open Issues** has one entry for each of them, except for destinations that are turned off.
- Integrations are skipped. Automatic exports, scheduled monthly packages and hosted text recognition wait. They continue
  after the installation. A manual export fails with the reason.

A plugin with other requests than before needs your approval again. An ERP plugin always does.
Install the plugin with the same ID. If it is not in a source anymore, add its URL or remove the
integration, destination or connection.

## Test invoices

The included integration **Test invoices** makes random invoices, so you can try BillCraft without
real ones. Add it with **+** next to **Your Integrations**, or under **Settings → Plugins →
Collectors**, and click **Start**.

- **Single invoices** come from different made-up suppliers in German or English, in five layouts and
  with different VAT rates. Some are credit notes. One layout has labels that BillCraft does not know, so that you can try
  [remembered places](payment-review.md#places-that-billcraft-remembers).
- **A monthly series** comes from one supplier. The newest invoice can be missing, one can arrive
  twice, and one can be much more expensive than the others.

**Files** sets what kind of file the invoices are: PDFs with text, scans, PDFs with e-invoice data
(like ZUGFeRD and Factur-X), e-invoices as XML (like XRechnung), or a mix of all. A monthly
series has only one kind, which a mix chooses at random. Scans need the
program `pdftoppm` (Poppler). The e-invoice files are simplified, so a strict validator may reject them.

The invoices arrive in the Inbox like emails, so BillCraft has to read their values. **Values read**
then compares what BillCraft found with what each invoice says. They can also arrive accepted and
complete, like invoices from a website.

Every supplier name says TEST, and so does every page that BillCraft draws as an invoice. The suppliers, VAT IDs and bank codes do not exist.
Test invoices are not exported, not sent to the ERP and not part of the read API or notifications,
unless you turn on **Allow exports and the ERP** in the integration. You can still download them, also as a ZIP file.
If you set up a paid service for text recognition, it reads test invoices as well.

The integration runs only when you start it, unless you turn on **Part of Run all** under
**Advanced**. **Delete test invoices** in the same place removes all its invoices for good.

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

### Plugins after an update to 2.18.0

Since version 2.18.0, each organization has its own plugins. When this version first opens the data of an older one, or
restores its backup, each organization gets a copy of the plugins that it uses. Every organization gets those that none
uses. Settings, keys and approvals stay valid. An older version cannot open the data afterwards or restore a new
backup, so save a copy of the data folder before the update.

### Scheduled backups

Under **Settings → Backup & Restore → Scheduled backups**, BillCraft can write the same ZIP to a folder by itself, every
day or every week. It contains the documents and settings of all organizations.

- **Folder.** Enter the full path of a folder that exists. BillCraft does not create it, because a missing folder can
  mean that its disk is not connected. For a disk that is not always connected, choose a subfolder on it, because an
  empty mount point can stay when the disk is gone. Choose a folder on another disk: the page warns if it is inside the data folder,
  because losing that disk loses both.
- **Backups to keep.** After a new backup is complete, BillCraft removes its own oldest ones from the folder. It never
  removes other files, and none that somebody changed. If you choose another folder, the backups in the old one stay.
  The folder needs space for one more backup than you keep.
- **Credentials** are left out unless you turn them on. The ZIP is not encrypted, so everyone who can read it can use them.
- **Back up now** writes a backup with the saved settings at once. It counts as one of the backups to keep.
- **If something goes wrong,** the existing backups stay as they are. BillCraft tries again after 15 minutes, later
  after up to 4 hours. Until a backup succeeds, the failure is shown on the page with its reason, and under **Open Issues**, also if a
  backup is 3 hours overdue. To get a message, turn on **Backups** under **Settings → Notifications**.
- You can use BillCraft during a backup, and it does not interrupt collecting. An unfinished file starts with a dot
  and ends with `.partial`.
- A restored installation writes no backups until you save these settings again.

**With Docker,** give the container a folder of the host, best on another disk than the volume `billcraft-data`.
BillCraft runs as the user 1000 there and must be able to write to it:

```sh
sudo mkdir -p /mnt/backup-disk/billcraft
sudo chown 1000:1000 /mnt/backup-disk/billcraft
```

Add the folder in `docker-compose.yml`, run `docker compose up -d`, and enter `/backups` as the folder in BillCraft:

```yaml
    volumes:
      - billcraft-data:/data
      - /mnt/backup-disk/billcraft:/backups
```

A folder that is not in this list is inside the container and is lost when the container is created again.

**The desktop app** only writes backups while it is open. If it was closed at the chosen time, it writes one after the next start.
A folder that a cloud service synchronizes also works.

### Backups on the command line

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
export credentials, custom plugins and integration configuration. This ZIP is not encrypted,
even if the data folder is. It can be restored on an installation with another key.
Without that option, custom plugin definitions, arbitrary integration configuration, and
connection URLs that may contain secrets are omitted. So are export settings with an address in
their text, such as an email message with a link. API keys and access tokens of provider
plugins and of the ERP connection are never included, so enter them again after a restore. A
backup with invoices contains the ERP address, mappings, record links and bank settings, so that a restored
installation does not send invoices twice. The [ERP connection stays
disabled](financial-integrations.md#backups) until you enter its credential. Browser sessions,
exported copies, and environment variables such as `BC_PASSWORD` are outside the backup. You
may need to sign in again or update local paths on the destination installation. The text read
from PDFs for tagging rules is not in the backup: the restored instance reads the PDFs again in
the background.

Restore requires a new folder, verifies the PDFs and imports the records before making the
folder available. Point the destination instance at the restored folder with `--data` or
`BC_DATA_DIR`. For the desktop app in a macOS application bundle, use the executable under
`BillCraft.app/Contents/MacOS/billcraft`.

## Encrypt saved credentials

BillCraft can encrypt the credentials in its database: website and mailbox sign-ins with their
one-time code secrets, the SMTP password, addresses and keys of export destinations, webhook
and service addresses of notifications, password settings of collectors, keys of data providers, and the ERP
credential. A copy of the data folder is then not enough to read them. **Settings → Server → About
this server** shows whether they are encrypted.

**On your computer**, the BillCraft window creates a key in the system keychain on its first start
and uses it from then on. After an update, macOS can ask whether BillCraft may use the key. Choose
**Always Allow**. On Windows, the key is in the Credential Manager. If the system has no keychain, use a key file as on a server.

**On a server**, create a key next to `docker-compose.yml`, outside the data folder:

```sh
openssl rand -hex 32 > billcraft-key.txt
sudo chown 1000 billcraft-key.txt && sudo chmod 400 billcraft-key.txt
```

The container runs as user 1000, which must be able to read the file. Then remove the comment signs
from the lines about the key in `docker-compose.yml` and run `docker compose up -d`. Outside Docker,
set `BC_SECRET_KEY_FILE` to the path of the file.

On the next start, BillCraft encrypts the credentials that it already has, and removes the
unencrypted ones from the database and from a retained `state.json`. It cannot remove them from
backups, snapshots or disk sectors that you or the system kept from before.

**Keep a copy of the key in a safe place, but not together with backups of the data folder.** Without the key,
BillCraft still starts, but it cannot read the credentials or save new ones. It keeps the encrypted
values, so they work again once the key is back. If the key is lost, create a new one and enter the
credentials again. The settings list which ones are missing.

The same applies from the first start with `BC_SECRET_KEY_FILE`: if BillCraft cannot use the file, or the variable is empty,
it does not save new credentials unencrypted. Those from before keep working. A backup that includes
credentials needs all of them, so BillCraft refuses it while some cannot be read.

To change the key, put the new one on the first line of the file and leave the earlier one on
the second line. Restart BillCraft, check that the settings show **Encrypted** and no missing credentials,
and remove the second line.

BillCraft must be able to decrypt the credentials itself. Encryption therefore does not protect
against someone who controls the account that runs BillCraft. The browser profiles of website
integrations, which contain signed-in sessions, and the token of the MCP server are not encrypted.

## Settings by environment variable

To disable the web password, set `BC_PASSWORD` to an empty string (`BC_PASSWORD: ""`
in Docker Compose) and recreate the container. Anyone who can reach the server can then
use the web interface, unless [people](#people-and-roles) have their own access. They still sign in.

| Variable | Meaning |
|---|---|
| `BC_PASSWORD` / `BC_PASSWORD_FILE` | Password that protects the web interface and creates the [first administrator](#people-and-roles). An explicitly empty `BC_PASSWORD` turns this password off, even if `BC_PASSWORD_FILE` is set. When `BC_PASSWORD` is unset, the password file is used. Restart the server after changing this. |
| `BC_PASSWORD_RESCUE` | `1` or `true` lets the server password create another administrator. Only for when [no administrator can sign in](#people-and-roles) any more. |
| `BC_SECRET_KEY_FILE` | File with the key that [encrypts saved credentials](#encrypt-saved-credentials). It must not be in the data folder. Restart the server after changing this. |
| `BC_PORT`, `BC_HOST` | Where the web interface listens (8080, 0.0.0.0 in Docker) |
| `BC_DATA_DIR` | Data folder (`/data` in Docker) |
| `CHROME_PATH` | Chromium for website integrations (included in the image) |
| `BC_PLUGIN_REPO` | Another GitHub plugin collection (`owner/repo`) |
| `BC_VNC` | `1` (Docker default): live browser window via noVNC; `0`: picture view |
| `BC_OCR_LANGUAGES` | Tesseract languages, `deu+eng` by default (the first one leads) |
| `BC_TEST_APP` | `1`: the green icon in the web interface is orange with a TEST banner, also while a normal release is installed. [Test builds](#test-builds-from-main) always have it there. |
| `BC_PDF_TOOLS_DIR` | Folder(s) with Poppler and Tesseract, searched before `PATH` |
| `BC_PDF_TEXT_MAX_PAGES`, `BC_PDF_OCR_MAX_PAGES`, `BC_PDF_TEXT_TIMEOUT_SECS` | Limits per PDF (200, 20, 60) |

## On your computer

`cargo run --release` opens the window; the web interface runs alongside on
`http://127.0.0.1:8787` for setting things up. Website integrations need Chrome or Chromium installed.
`billcraft --headless` (or `billcraft serve`) runs only the server and background jobs.

### Payment slip recognition providers

Payment recognition is off by default. Under **Settings → Plugins → Text recognition**, install
**Mistral OCR**, **Azure Document Intelligence**, **Google Document AI** or **Docling**, open its
settings and turn it on for the current organization. The page
shows the address that gets the PDFs. Only the selected provider receives them. There is no automatic
cloud fallback. Existing local PDF extraction and tagging continue.

**Local OCR** is part of BillCraft and sends nothing. It needs no key, only Poppler and Tesseract, which the Docker
image contains. Its page says if one of them or the language data is missing. It is off until you turn it on,
and is [less reliable than a hosted provider](payment-review.md#local-ocr) with poor scans and unusual forms.

For a hosted provider, enter the API key, or for Google the service account's JSON file, on the same page. BillCraft stores it
encrypted for this organization, provider and address, and never shows it again. If the address
changes, enter the key again. Backups do not contain the key, so the provider is off after a restore.
Open BillCraft over HTTPS while you enter a key, because others in the network can read it over HTTP. A server accepts a key only with a web password
(`BC_PASSWORD` or `BC_PASSWORD_FILE`) and an encryption key (`BC_SECRET_KEY_FILE`). The desktop app
uses the system keychain and needs no password, as long as it listens only on this computer.

Environment variables keep working. Enter the variable's **name** under **Use an environment variable
instead**, not the key itself, and use a separate variable for each organization. In Docker, pass it
into the container. A saved key takes precedence, also while BillCraft cannot use it, for example after
its address changed. Changing from a variable to a saved key does not analyze a PDF again, as long as
the variable's name stays in the settings.

Before version 2.12.0, BillCraft contained these providers. After the update, install the plugin of the one
that you use. **Settings → Plugins** lists it first. Until then, new PDFs wait. The settings, keys,
results and page counts stay, and BillCraft does not analyze any PDF again.

PDFs also wait while the address of the provider needs your approval, when an update needs more settings, and
when BillCraft cannot use the saved key any more, for example after the plugin was deleted and installed again.
They continue once you save what is missing, with the settings of that time.

If a plugin update changes the address of the selected provider, BillCraft sends nothing until you
approve the new address on this page.

Enabling sends **new PDFs** to the selected provider. Existing documents require **Analyze
payment details** in their preview. Changing provider/configuration keeps manual values and
starts a separate analysis cache; it does not migrate reviews into another provider's evidence.
The original PDFs remain here. Retention and processing location follow your provider account;
this setting does not enable a zero-data-retention agreement. Disabling cannot recall a request
already sent. No cloud accounts, processors or billable resources are created by BillCraft.

| Provider | Required configuration | Request limits enforced here |
| --- | --- | --- |
| Mistral OCR 4.1 (`mistral-ocr-4-1`) | EU/global endpoint; API key, or a variable such as `BC_MISTRAL_API_KEY` | 20 pages, 20 MiB |
| Azure Document Intelligence `prebuilt-layout`, API `2024-11-30` | Resource endpoint `https://NAME.cognitiveservices.azure.com`; F0/S0 tier; resource key, or a variable such as `BC_AZURE_DOCUMENT_KEY` | F0: 2 pages, 4 MB; S0: 20 pages, 20 MiB |
| Local OCR (included) | Poppler, and Tesseract for scans | 20 pages, 20 MiB |
| Docling Serve standard pipeline | Existing server origin, deployment version, optional OCR preset and API key | 20 pages, 20 MiB |
| Google Enterprise Document OCR (`OCR_PROCESSOR`) | EU/US location, project and processor IDs, optional pinned processor version; service-account JSON file, or a variable such as `BC_GOOGLE_DOCUMENT_CREDENTIALS` with the JSON or its path | 15 pages, 20 MiB |

**Free usage, checked 2026-12-15:** Azure lists **500 pages/month** on F0. Its first-two-page
restriction is why longer PDFs are rejected before upload rather than silently truncated.
Google's Enterprise Document OCR pricing lists the **first 1,000 pages free**; Form Parser,
Invoice Parser, add-ons and other processor types have separate charges. Mistral follows your
account's pricing. Check eligibility, billing units, current allowances and project/resource
quotas before enabling. BillCraft cannot account for usage by other applications or guarantee
that processing remains free. [Azure pricing](https://azure.microsoft.com/en-us/pricing/details/document-intelligence/),
[Azure limits](https://learn.microsoft.com/en-us/azure/ai-services/document-intelligence/service-limits),
[Google pricing](https://cloud.google.com/products/document-ai/pricing).

For **Azure**, provision a Document Intelligence resource in the intended region, select its
actual F0/S0 tier here, and provide its resource key. Polling is limited to the configured
resource's HTTPS operation URLs. An operation URL is saved before polling; interrupted Azure
jobs resume that operation instead of resubmitting the PDF. If Azure reports a result expired or
missing (404/410), its ID is cleared and the next explicit retry warns that a new submission can
incur charges. An ambiguous initial submission
without an operation ID still requires manual retry. Changing the resource/key reference or
provider invalidates pending work rather than sending credentials to an old endpoint.

For **Google**, enable the Document AI API in a billing-enabled Cloud project and create an
**Enterprise Document OCR** processor in `eu` or `us`. Do not substitute an Invoice/Form Parser
under the assumption that its usage has the same free allowance. Give the service account
Document AI processing permission plus `documentai.processors.get` on the intended
project (for example `roles/documentai.viewer`, or a custom role with processing and metadata-read
permissions). BillCraft checks processor type before uploading and rejects non-OCR processors. Use its JSON credential or a protected mounted JSON file referenced by the configured
environment variable. The OAuth library obtains renewable scoped tokens; pasted access tokens
are unsupported. The token exchange always uses Google's official endpoint. A pinned processor
version is recommended; if using the deployed default, explicitly analyze again after changing
that default. Keep the processor region and selected location consistent.

Mistral supplies semantic payment-field annotations. Azure/Google supply text and layout;
BillCraft interprets explicit German/English payment-form labels locally. Unfamiliar layouts,
ambiguous next-line values, and multiple forms on one page require manual mapping. This is a
functional difference, not a claim that one provider's accuracy has been measured as better.

All providers use bounded responses, one active analysis job, a 90-second HTTP timeout and a
240-second overall deadline. Interrupted/failed synchronous requests are not automatically
replayed; explicit retry may incur another charge. Azure operations with saved IDs can resume.
Cache identity includes organization, original PDF hash, provider/model, active configuration and
analysis version. Enabling does not backfill the archive. Schema 5 adds recoverable Azure
operation state; old documents, Mistral caches and saved review choices remain readable.

PDF input only. Source preview and local EPC QR decoding need Poppler (`pdfinfo`, `pdftoppm`),
found through `BC_PDF_TOOLS_DIR` as before. QR support remains BCD/SCT versions 001/002.
See [payment review](payment-review.md) for user-facing behavior and evidence limitations.

### Monthly OCR page cap

Set **Monthly page limit** on the page of the provider. The cap is shared
across all hosted OCR providers of that organization. Blank means unlimited; `0` stops
new submissions. The settings panel shows submitted and remaining pages for the current UTC
calendar month. The full PDF page count is reserved atomically and saved before upload; a
submission that would exceed the cap is rejected in full. Cached results, source previews,
local QR decoding, and resuming/polling an existing Azure operation do not consume pages.
Explicit retries count again. Failed/uncertain outcomes keep their reservation, including a
crash between reservation and sending. This conservative counter may therefore exceed actual
provider usage. Failed jobs need an explicit retry after raising the cap or starting a new month.

Changing a cap preserves cached analysis and saved reviews. Omitted limits in older settings
updates preserve the current cap; explicit `null` removes it. Monthly usage persists across
restarts, provider changes and backups that include settings. Documents-only backups exclude
provider configuration and usage. Restoring an older settings backup also restores its older
counter. This cap covers BillCraft payment OCR submissions, not other applications/accounts,
provider billing units, optional server-side enrichment, or existing invoice text extraction.
Keep provider-side quotas/billing controls as well.

### Docling comparison adapter

Open the settings of **Docling** to connect to an existing `docling-serve` deployment. Enter its
server origin (default `http://localhost:5001`), a deployment/version label, and optionally its
OCR preset ID. The version label and preset enter cache identity; change the label after
updating server models. BillCraft posts a PDF to `/v1/convert/file`, requests JSON from the
standard pipeline, and maps Docling reading order, provenance spans and page coordinates into
the same review model. Single-page two-cell label/value rows are supported; ambiguous rows,
multiple-page tables and unsupported graph data are omitted with a partial-result warning.
This adapter supports comparing providers through explicit analyses; it does not run several
providers automatically or claim measured accuracy parity.

Run the service separately; BillCraft does not install it. For the local baseline in issue #3,
set `DOCLING_SERVE_ENABLE_REMOTE_SERVICES=false` on Docling and configure a local OCR preset.
Server-side presets determine the OCR engine; a preset that uses an external service is subject
to that service's costs and retention. BillCraft explicitly requests the standard pipeline and
disables picture description/code/formula enrichment. See the official
[Docling Serve API](https://github.com/docling-project/docling-serve/blob/main/docs/usage.md)
and [server configuration](https://github.com/docling-project/docling-serve/blob/main/docs/configuration.md).

An unauthenticated local server needs no key. For authenticated Docling, enter the API key on the page, or
set a variable such as `BC_DOCLING_TEAM_KEY` and its companion
`BC_DOCLING_TEAM_KEY_ORIGIN=https://docling.example.com` in BillCraft's server environment.
Only matching origins can receive that key; changing an imported endpoint cannot forward it
to another server. Enter only `BC_DOCLING_TEAM_KEY` in the UI. Requests use `X-Api-Key`.
HTTPS is supported remotely. HTTP accepts localhost/private IPs and `host.docker.internal`;
for Docker DNS names explicitly allow origins on the BillCraft server, for example
`BC_DOCLING_HTTP_ORIGINS=http://docling:5001`. Multiple allowed origins are comma-separated.
In containers, `localhost` means the BillCraft container, not the host or another service.
