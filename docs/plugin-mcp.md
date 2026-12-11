# Plugin development MCP

BillCraft includes an optional MCP server for developing and fixing vendor plugins.
It is **disabled by default**, including when upgrading an existing data folder.
While disabled, no MCP listener or MCP background task runs.

For coding assistants, use the repository's
[BillCraft plugin development skill](../.agents/skills/billcraft-plugin-development/SKILL.md)
with `$billcraft-plugin-development`. To use it from a separate vendor repository,
install that skill folder into your assistant's skills directory. The skill uses MCP
for authoring guidance and the edit, run, and browser-debugging workflow.

## Enable and connect

1. Open **Settings → Server → Plugin development (MCP)**.
2. Check **Enable MCP server**, choose a local port (default `8979`), and click **Save**.
   Port `0` chooses an available port; use the URL shown after saving.
3. Copy the displayed client configuration into your MCP client. The transport is
   [Streamable HTTP](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports),
   with a bearer token in the `Authorization` header. For example:

   ```json
   {
     "mcpServers": {
       "billcraft-plugins": {
         "url": "http://127.0.0.1:8979/mcp",
         "headers": { "Authorization": "Bearer <token from settings>" }
       }
     }
   }
   ```

Client configuration formats vary; use the displayed URL and header in your client's
HTTP MCP configuration. The server negotiates MCP version `2025-06-18`, returns JSON
responses, and does not provide an SSE stream or require session IDs.

The server binds only to `127.0.0.1`, requires its token, and rejects browser-origin
requests. It runs on the BillCraft instance selected in the desktop app, so a remote
instance's MCP URL refers to that server's localhost. Docker's published web port
does not expose the MCP listener. Keep access local or use a private tunnel.

Uncheck **Enable MCP server** and save to close the listener and cancel outstanding
MCP requests. Existing collection runs continue normally. Enablement is saved, so an
enabled server starts again with BillCraft. A busy port leaves a settings change
unsaved and preserves an existing listener; startup failures are logged and shown as
**Stopped** in settings.

The token is generated on first enable and saved in `mcp-token` in the data folder
(permissions `0600` on Unix). It stays stable across restarts and toggles. It is not
stored in settings or included in application backups. To rotate it, disable MCP,
delete that file, enable MCP again, and update your client configuration.

## Development workflow

1. Read `plugin_reference` for the plugin format, supported actions, and an example.
2. Use `plugin_list` and `plugin_get` to inspect an installed plugin, or start a new
   definition from the example. `plugin_validate` checks it without saving.
3. Use `plugin_save` to create a local plugin or edit an installed plugin by its
   `plugin_id`. Edits use the same validation and modified-source tracking as the UI.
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

The token grants development access across the instance, including signed-in pages,
JavaScript execution, plugin edits, run logs, and collection. Treat it as a password.
Ordinary scoped automation API credentials do not authorize MCP access.
