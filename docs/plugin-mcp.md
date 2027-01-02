# Plugin development MCP

`plugin_list` includes the resolved package kind. `plugin_validate` checks the same package
contract as the store and returns its kind and schema version. Provider packages can be
installed independently of integrations. The reference example and browser tools describe
invoice collectors. See [Package metadata](../PLUGINS.md#package-metadata).

BillCraft includes an optional MCP server for developing and fixing vendor plugins.
It is **disabled by default**, including when upgrading an existing data folder.
MCP uses `/mcp` on the existing web server. While disabled, that endpoint returns
HTTP 404; no MCP background task or separate listener runs.

For coding assistants, use the repository's
[BillCraft plugin development skill](../.agents/skills/billcraft-plugin-development/SKILL.md)
with `$billcraft-plugin-development`. To use it from a separate vendor repository,
install that skill folder into your assistant's skills directory. The skill uses MCP
for authoring guidance and the edit, run, and browser-debugging workflow.

## Enable and connect

1. Open **Settings → Server → Plugin development (MCP)**.
2. Check **Enable MCP server** and click **Save**.
3. [Create a key](#your-key) with the permission **Plugin development (MCP)**. A server without sign-in has no keys and shows
   a token instead.
4. Copy the displayed client configuration into your MCP client, and replace `YOUR_KEY`. The transport is
   [Streamable HTTP](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports),
   with a bearer token in the `Authorization` header. For example:

   ```json
   {
     "mcpServers": {
       "billcraft-plugins": {
         "url": "http://localhost:8080/mcp",
         "headers": { "Authorization": "Bearer <your key>" }
       }
     }
   }
   ```

Client configuration formats vary; use the displayed URL and header in your client's
HTTP MCP configuration. The server negotiates MCP version `2025-06-18`, returns JSON
responses, and does not provide an SSE stream or require session IDs.

The endpoint shares the web interface's host and port. With Docker's existing
`8080:8080` mapping, use `http://<docker-host>:8080/mcp`; no additional port mapping
or bind-address option is needed. A reverse proxy serving BillCraft under
`https://example.com/billcraft/` must forward `/billcraft/mcp` to `/mcp`, preserving
the `Authorization` and `MCP-Protocol-Version` headers and the POST response.
Settings builds the connection URL from the web address you are using, including
any installation prefix. For remote clients, use HTTPS or a private tunnel.

### Your key

Each person uses an own key with the permission **Plugin development (MCP)**: click your name at the bottom of the
sidebar, and choose **New key**. Only administrators can give this permission, only to a key for all organizations,
because plugin development covers all of them, and it needs the switch **Settings → Server → Programs may read and change settings**.
Removing the key, or the rights of its owner, ends the access at once. Web sign-in cookies and keys without this
permission cannot use MCP. Browser-origin requests are rejected.

Uncheck **Enable MCP server** and save to deactivate the endpoint and cancel outstanding
MCP requests. Existing collection runs continue normally. Enablement is saved, so an
endpoint activates again with BillCraft. Token initialization failures are logged
and shown as **Stopped** in settings. Existing installations retain their enabled
setting and token; the old separate MCP port is ignored. Update previously configured
MCP clients to use the main web server's `/mcp` URL.

### The shared token

Before version 2.17.0, all MCP clients used one token from **Settings → Server**. It belongs to nobody, and no permission limits
it. It keeps working after an update, until an administrator removes it there. Do this once your clients use keys.

A server on which nobody signs in has no keys, so it still makes such a token when you enable MCP, and **Client
configuration** contains it. It keeps working when people get a sign-in later, so remove it then. It is saved in `mcp-token` in the data folder (permissions `0600` on Unix), and not in
settings or backups. To replace it, disable MCP, delete that file and enable MCP again.

## Development workflow

1. Read `plugin_reference` for the plugin format, supported actions, and an example.
2. Use `plugin_list` and `plugin_get` to inspect an installed plugin, or start a new
   definition from the example. `plugin_validate` checks it without saving, and warns if
   its ID is reserved for an exporter included with BillCraft. Plugins belong to an organization:
   `plugin_list` names it for each plugin, and two organizations can have a plugin with the
   same ID. With several organizations, pass `org_id` to `plugin_get` and `plugin_save`.
   BillCraft never guesses it, and its error message lists the choices.
3. Use `plugin_save` to create a local plugin or edit an installed plugin by its
   `plugin_id`. It changes the plugin only in that organization. Edits use the same validation and modified-source tracking as the UI.
   They update BillCraft's installed copy; they do not write to the source repository.
   Keep the final definition in your plugin repository with your normal editor.
4. Create an integration for the plugin in BillCraft's UI if needed, then select it
   with `integration_list`. Saved credentials and configuration values are omitted
   from that tool's response.
5. Start `integration_run` and poll `run_status` for step logs, errors, and prompts.
   The default mode, `sign-in`, tests authentication only. `options` loads configuration
   choices. `force` collects invoices and may trigger configured exports.
6. During the run, use `browser_list` to find the live browser. `browser_screenshot`
   returns its screen, `browser_evaluate` runs JavaScript to inspect the DOM or test
   selectors, and `browser_input` clicks, types, presses keys, scrolls, navigates, or
   reloads. `browser_network` inspects captured responses and optional response bodies.
   These tools share the running plugin's signed-in browser; coordinate actions with
   the plugin's current step. Browsers are available only while their integration runs.
7. Use `browser_signed_in` after completing manual login, or `run_answer` with the
   prompt ID from `run_status` to answer a pending configuration choice.
8. Use `run_stop`, wait for the run to stop, edit with `plugin_save`, and rerun. A run
   uses the plugin definition loaded when it started; editing is blocked during runs.

This permission grants development access across the instance, including signed-in pages,
JavaScript execution, plugin edits, run logs, and collection. A plugin also decides what happens with the saved
passwords of its integrations. So only give it to programs that you trust with these accounts.
