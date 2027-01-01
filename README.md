# BillCraft

[![Upstream schema](https://github.com/EckPhi/billcraft/actions/workflows/upstream-schema.yml/badge.svg?branch=main)](https://github.com/EckPhi/billcraft/actions/workflows/upstream-schema.yml)

BillCraft collects invoices from websites and email inboxes and accepts uploaded PDFs. It keeps
each organization's invoices separate and can send them to a folder, a webhook, Paperless-ngx,
sevdesk, Lexware Office, or an email address.

## Quick start

**Docker.** In this repository, set your own `BC_PASSWORD` in `docker-compose.yml`, then run:

```sh
docker compose up -d --build
```

Open `http://<server>:8080`, enter that password and create your own sign-in. Set up HTTPS before exposing BillCraft to the internet.
Invoices, settings, and browser sign-ins are stored in the `billcraft-data` Docker volume.

**Desktop.** Download a build from [GitHub Releases](https://github.com/EckPhi/billcraft/releases).
The app can run BillCraft locally or connect to a server through **Instances**.
On Windows, run `BillCraft-Windows-x86_64.exe`; see [Windows](docs/setup.md#windows) for the warning that Windows shows.
Website integrations need Chrome or Chromium on local desktop installs. On Windows, Microsoft Edge works too.

## Collect your first invoice

1. Open **Settings → Plugins → Collectors** to install website plugins from Invoice Radar (**Official**),
   or set up email collection there.
2. Use **+** in the sidebar to add an integration. Save its login for unattended collection, or
   click **Start**, sign in through the live browser in **Collect**, and choose **I'm signed in**.
3. Add a destination with **+** next to **Your Destinations** in the settings. Set the
   collection schedule under **Settings → Server**. The default is every 24 hours.

## Documentation

| Guide | Covers |
| --- | --- |
| [Setup and maintenance](docs/setup.md) | Desktop builds, remote instances, browser sign-in, storage, backups, and environment variables |
| [Invoice tagging and exports](docs/tagging.md) | Tag groups, rules, OCR, folder patterns, and export validation |
| [Monthly closing](docs/monthly-closing.md) | Set up, test and run the monthly package for the tax adviser, corrections and recovery |
| [Automation and scanned uploads](docs/automation.md) | CLI profiles, scoped credentials, JSON output, and PDF upload API |
| [Website plugins](PLUGINS.md) | Plugin authoring, supported actions, and [upstream schema compatibility](PLUGINS.md#upstream-schema-compatibility) |
| [Plugin development MCP](docs/plugin-mcp.md) | Optional MCP server for editing plugins, reading run logs, and debugging live browsers |

## License

[GNU Affero General Public License v3.0 or later](LICENSE).
