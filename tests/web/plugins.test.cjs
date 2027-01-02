const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const sources = [{ id: 'official', name: 'Official' }, { id: 'custom/id', name: 'Custom' }];
const catalogs = {
  official: { plugins: [{ file: 'shared.json', location: '/official/shared.json' }, { file: 'new.json', location: '/official/new.json' }] },
  'custom/id': { plugins: [{ file: 'shared.json', location: '/custom/shared.json' }, { file: 'blocked.json', location: '/custom/blocked.json', incompatibility: 'Unsupported capability' }] },
};
function harness(tab = 'all', responses = catalogs, check = async () => ({ latest_version: null })) {
  const calls = [], errors = [], messages = [], reloads = [];
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs, value: attrs.value ?? '', style: {}, children: children.flat(Infinity), isConnected: true,
    append(...nodes) { this.children.push(...nodes.flat(Infinity)); },
    replaceChildren(...nodes) { this.children = nodes.flat(Infinity); },
    addEventListener(type, handler) { this[type] = handler; },
  });
  const context = vm.createContext({ ...require('./language.cjs'), ...require('./roles.cjs'),
    currentOrg: 'org', parts: () => ['settings', 'plugins'], icon: () => null, newPluginIntegration() {}, editDestination() {},
    S: { orgs: [{ id: 'org', name: 'My Company' }], ui: { pluginTab: tab }, integrations: [], destinations: [], state: { organization: 'My Company' }, pluginSources: sources, plugins: [{ id: 'installed', name: 'Installed plugin', version: '1', source_category: 'official', source_file: 'shared.json', file_path: '/official/shared.json' }] },
    h, inp: (value, attrs) => h('input', { value, ...attrs }), sel: () => h('select'),
    field: (name, input) => h('label', {}, name, input), confirmBox() {}, rowItem: (...children) => h('div', {}, ...children),
    avatar: () => null, newEmailIntegration() {}, newTestIntegration() {}, managePluginSources() {}, renderInPlace() {}, reload: async (...keys) => reloads.push(keys), toast: (message) => messages.push(message),
    fail: (error) => errors.push(error),
    api: async (method, path, body) => {
      if (path === '/api/payment-ocr') return responses.ocr;
      if (path.startsWith('/api/plugins/pending')) return { updates: [], steps: [], blocked: [], ...responses.pending };
      calls.push({ method, path, body: body && JSON.parse(JSON.stringify(body)) });
      if (method === 'POST' && path.endsWith('/check')) return check(path);
      if (method === 'GET') {
        const response = responses[new URL(path, 'http://localhost').searchParams.get('source')];
        if (response instanceof Error) throw response;
        return response;
      }
    },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const pluginCatalogs ='), source.indexOf('async function managePluginSources(')), context);
  const popups = [];
  context.popup = (anchor, items) => { popups.push(h('div', {}, items)); return () => {}; };
  // The page with its header actions, as the settings show it.
  context.pluginsPage = (...args) => h('main', {}, context.pluginActions(), context.pluginsSettings(...args));
  const tree = context.pluginsPage();
  const pending = (value) => { responses = { ...responses, pending: value }; };
  return { pending, context, tree, popups, calls, errors, messages, reloads, settle: () => new Promise(setImmediate) };
}
// An update as the server lists it.
const update = (id, changes = {}) => ({ id, name: 'Installed plugin', homepage: '', plugin_kind: 'invoice-collector', source: 'official', installed: '1',
  version: '2', sha256: null, edited: false, kind: null, destinations: [], organization: { id: 'org', name: 'My Company' }, ...changes });
function nodes(tree) {
  return tree && typeof tree === 'object' ? [tree, ...tree.children.flatMap(nodes)] : [];
}
const text = (tree) => nodes(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
// Opens the menu of an installed plugin and returns it.
async function menu(app, tree, name) {
  await click(nodes(tree).find((node) => node.attrs['aria-label'] === `More actions for ${name}`));
  return app.popups.at(-1);
}
async function click(node) { await node.attrs.onclick({ currentTarget: node }); }

test('All lists installed plugins and available plugins from every source', async () => {
  const app = harness();
  await app.settle();
  assert.match(text(app.tree), /Installed plugin/);
  assert.match(text(app.tree), /new.json/);
  assert.match(text(app.tree), /\/custom\/shared.json/);
  assert.equal(nodes(app.tree).filter((node) => node.tag === 'button' && node.children.includes('Install')).length, 2);
  const customRow = nodes(app.tree).find((node) => node.attrs.class === 'rowi plugin-card' && text(node).includes('/custom/shared.json'));
  await click(nodes(customRow).find((node) => node.tag === 'button'));
  assert.deepEqual(app.calls.at(-1), { method: 'POST', path: '/api/plugins/install', body: { source: 'custom/id', file: 'shared.json' } });
});

test('All keeps successful catalogs visible when another source fails', async () => {
  const app = harness('all', { ...catalogs, official: new Error('Source unavailable') });
  await app.settle();
  assert.match(text(app.tree), /Source unavailable/);
  assert.match(text(app.tree), /\/custom\/shared.json/);
  assert.match(text(app.tree), /Unsupported capability/);
  const blockedRow = nodes(app.tree).find((node) => node.children.includes('blocked.json'));
  assert.equal(nodes(blockedRow).some((node) => node.tag === 'button'), false);
});

test('source selection loads only its catalog and excludes its installed files', async () => {
  const app = harness('official');
  await app.settle();
  assert.match(text(app.tree), /new.json/);
  assert.doesNotMatch(text(app.tree), /\/custom\//);
  assert.equal(app.calls.length, 1);
  assert.equal(nodes(app.tree).filter((node) => node.children.includes('shared.json')).length, 0);
});

test('All searches available catalogs and refreshes all sources', async () => {
  const app = harness();
  await app.settle();
  const search = nodes(app.tree).find((node) => node.tag === 'input');
  search.value = '/custom/';
  search.input();
  assert.match(text(app.tree), /shared.json/);
  assert.doesNotMatch(text(app.tree), /new.json/);
  await click(nodes(app.tree).find((node) => node.children.includes('Refresh catalog')));
  await app.settle();
  assert.equal(app.calls.filter((call) => call.method === 'GET').length, 4);
  assert.deepEqual(app.errors, []);
});


test('bulk check includes plugins outside the selected source and search, skips plugins without upstreams', async () => {
  const app = harness('official', catalogs, async () => ({ latest_version: '2' }));
  app.context.S.plugins.push(
    { id: 'custom/id', name: 'Custom plugin', version: '1', source_category: 'custom/id', source_url: 'https://example.com/plugin.json' },
    { id: 'local', name: 'Local plugin', version: '1' },
    { id: 'demo', name: 'Demo plugin', version: '1', source_url: 'demo' });
  app.context.S.ui.pluginSearch = 'nothing matches';
  const tree = app.context.pluginsPage();
  const button = nodes(tree).find((node) => node.children.includes('Check for updates'));
  assert.ok(button, 'bulk check is available');
  await click(button);
  assert.deepEqual(app.calls.filter((call) => call.method === 'POST').map((call) => call.path),
    ['/api/plugins/installed/check', '/api/plugins/custom%2Fid/check']);
  assert.equal(app.reloads.length, 1);
  assert.match(text(app.context.pluginsPage()), /2 updates available/);
});

test('bulk check continues after failure and reports the affected plugin', async () => {
  const app = harness('all', catalogs, async (path) => {
    if (path.includes('/installed/')) throw new Error('Source unavailable');
    return { latest_version: null };
  });
  app.context.S.plugins.push({ id: 'second', name: 'Second', version: '1', source_file: 'second.json' });
  await click(nodes(app.context.pluginsPage()).find((node) => node.children.includes('Check for updates')));
  assert.equal(app.calls.filter((call) => call.method === 'POST').length, 2);
  const result = text(app.context.pluginsPage());
  assert.match(result, /1 up to date/);
  assert.match(result, /1 failed/);
  assert.match(result, /Installed plugin: Source unavailable/);
  assert.equal(app.reloads.length, 1);
});

test('bulk check stays disabled across renders while running and when no plugins can be checked', async () => {
  let finish;
  const app = harness('all', catalogs, () => new Promise((resolve) => { finish = resolve; }));
  const pending = click(nodes(app.tree).find((node) => node.children.includes('Check for updates')));
  const running = app.context.pluginsPage();
  const button = nodes(running).find((node) => node.tag === 'button' && text(node).includes('Checking'));
  assert.equal(button.attrs.disabled, true);
  assert.match(text(running), /0 of 1/);
  await app.context.checkAllPluginUpdates();
  assert.equal(app.calls.filter((call) => call.method === 'POST').length, 1);
  finish({ latest_version: null });
  await pending;
  assert.equal(nodes(app.context.pluginsPage()).find((node) => node.children.includes('Check for updates')).attrs.disabled, false);
  app.context.S.plugins = [];
  assert.equal(nodes(app.context.pluginsPage()).find((node) => node.children.includes('Check for updates')).attrs.disabled, true);
});

test('the provider view lists provider packages and incompatible future kinds without collector actions', async () => {
  const app = harness('official', {
    official: { plugins: [
      { file: 'legacy.json', kind: 'invoice-collector' },
      { file: 'plugins-v2/collector.json', kind: 'invoice-collector' },
      { file: 'plugins-v2/supplier.json', kind: 'supplier-data-provider' },
      { file: 'plugins-v2/ocr.json', kind: 'future-provider', incompatibility: 'Unsupported plugin kind' },
    ] },
  });
  app.context.S.plugins.push({
    id: 'installed-provider', name: 'Installed supplier', version: '1', kind: 'supplier-data-provider',
    collector: false, source_category: 'official', source_file: 'plugins-v2/installed.json',
  });
  await app.settle();
  assert.match(text(app.tree), /plugins-v2\/collector\.json/);
  const collectors = text(app.context.pluginsPage('collector'));
  assert.match(collectors, /collector\.json/);
  assert.doesNotMatch(collectors, /supplier\.json|Installed supplier/);
  const providers = app.context.pluginsPage('provider');
  assert.match(text(providers), /Installed supplier/);
  assert.match(text(providers), /plugins-v2\/supplier\.json/);
  assert.match(text(providers), /Unsupported plugin kind/);
  assert.doesNotMatch(text(providers), /Add integration|Email|legacy\.json|collector\.json/);
});

test('a provider view opened during a collector catalog fetch refreshes when the request settles', async () => {
  let finishCatalog;
  const pending = new Promise((resolve) => { finishCatalog = resolve; });
  const app = harness('official', { official: pending });
  for (const node of nodes(app.tree)) node.isConnected = false;
  app.context.location = { hash: '#/settings/provider-plugins' };
  let providerView = app.context.pluginsPage('provider');
  app.context.render = () => { providerView = app.context.pluginsPage('provider'); };

  assert.match(text(providerView), /Loading catalog/);
  finishCatalog({ plugins: [{ file: 'supplier.json', kind: 'supplier-data-provider' }] });
  await app.settle();

  assert.match(text(providerView), /supplier\.json/);
  assert.doesNotMatch(text(providerView), /Loading catalog/);
  assert.equal(app.calls.length, 1);
});

test('exporter view lists only exporter packages and uses the store install action', async () => {
  const app = harness('official', {
    official: { plugins: [
      { file: 'collector.json', kind: 'invoice-collector' },
      { file: 'plugins-v2/provider.json', kind: 'supplier-data-provider' },
      { file: 'plugins-v2/new-exporter.zip', kind: 'exporter' },
      { file: 'plugins-v2/incompatible-exporter.zip', kind: 'exporter', incompatibility: 'Unsupported exporter ABI' },
    ] },
  });
  app.context.S.plugins.push({ id: 'existing', name: 'Installed exporter', kind: 'exporter', version: '1',
    source_category: 'official', definition: { id: 'installed-exporter', wasmAbiVersion: 1 } });
  await app.settle();
  const tree = app.context.pluginsPage('exporter');
  assert.match(text(tree), /Installed exporter/);
  assert.match(text(tree), /Unsupported exporter ABI/);
  assert.doesNotMatch(text(tree), /Add integration|Set up|collector\.json|provider\.json/);
  const buttons = nodes(tree).filter((node) => node.tag === 'button' && node.children.includes('Install'));
  assert.equal(buttons.length, 1);
  await click(buttons[0]);
  assert.deepEqual(app.calls.at(-1), {
    method: 'POST', path: '/api/plugins/install', body: { source: 'official', file: 'plugins-v2/new-exporter.zip' },
  });
});

test('a settling catalog leaves the installed plugin rows in place', async () => {
  let finishCatalog;
  const app = harness('official', { official: new Promise((resolve) => { finishCatalog = resolve; }) });
  app.context.S.plugins.push({ id: 'kept', name: 'Kept plugin', kind: 'exporter', version: '1',
    source_category: 'official', definition: { id: 'kept', wasmAbiVersion: 1 } });
  app.context.location = { hash: '#/settings/exporter-plugins' };
  let view = app.context.pluginsPage('exporter');
  app.context.render = () => { view = app.context.pluginsPage('exporter'); };
  const row = () => nodes(view).find((node) => node.attrs?.class === 'rowi plugin-row');
  const before = row();
  assert.ok(before);
  finishCatalog({ plugins: [{ file: 'plugins-v2/new.zip', kind: 'exporter' }] });
  await app.settle();
  assert.match(text(view), /plugins-v2\/new\.zip/);
  assert.ok(row() === before, 'the installed row was rebuilt');
});

test('indexed store displays cached status and binds install and update to the selected digest', async () => {
  const sha256 = 'a'.repeat(64);
  const publisher = 'billcraft-exporters';
  const reply = {
    plugins: [{ file: 'new.json', name: 'New collector', location: '/new.json', kind: 'invoice-collector', version: '1.1.0', sha256 }],
    warning: 'Refresh unavailable',
    verified_at: '2026-12-23T12:00:00Z',
  };
  const pending = { updates: [update('installed', { version: '1.1.0', sha256 })] };
  const app = harness('official', { ...catalogs, [publisher]: reply, pending });
  app.context.S.pluginSources = [{ id: publisher, name: 'BillCraft Plugins', source_type: 'index' }];
  app.context.S.ui.pluginTab = publisher;
  app.context.S.plugins[0].source_category = publisher;
  const previews = [];
  app.context.previewPlugin = (plugin, operation, selected) => previews.push({ id: plugin.id, operation, selected });
  const tree = app.context.pluginsPage();
  await app.settle();
  assert.match(text(tree), /Showing the last verified catalog/);
  assert.match(text(tree), /New collector/);
  assert.match(text(tree), /Refresh unavailable/);
  await click(nodes(tree).find((node) => node.tag === 'button' && node.children.includes('Changes')));
  assert.deepEqual(previews, [{ id: 'installed', operation: 'update', selected: pending.updates[0] }]);
  await click(nodes(tree).find((node) => node.children.includes('Install')));
  assert.deepEqual(app.calls.at(-1), {
    method: 'POST', path: '/api/plugins/install',
    body: { source: publisher, file: 'new.json', version: '1.1.0', sha256 },
  });
});

test('failed official refresh leaves cached offers visible and counts plugins as unchecked', async () => {
  const publisher = 'billcraft-exporters';
  const warning = 'Refresh unavailable';
  const updates = { installed: { installed: '1', version: '1.1.0', sha256: 'a'.repeat(64) } };
  const pending = { updates: [update('installed', { version: '1.1.0', sha256: 'a'.repeat(64) })] };
  const app = harness('official', { ...catalogs, pending, [publisher]: { plugins: [], updates, warning } },
    async () => ({ latest_version: '1.1.0', catalog_warning: warning }));
  app.context.S.pluginSources = [{ id: publisher, name: 'BillCraft Plugins', source_type: 'index' }];
  app.context.S.ui.pluginTab = publisher;
  app.context.S.plugins[0].source_category = publisher;
  app.context.S.plugins.push({ id: 'second', name: 'Second plugin', version: '1', source_category: publisher, source_file: 'second.json' });

  await app.context.checkAllPluginUpdates();
  const tree = app.context.pluginsPage();
  assert.match(text(tree), /0 updates available, 0 up to date, 0 failed, 2 unchecked/);
  assert.ok(nodes(tree).some((node) => node.tag === 'button' && node.children.includes('Update')));
  await click(nodes(await menu(app, tree, 'Installed plugin')).find((node) => node.children.includes('Check for update')));
  assert.equal(app.messages.at(-1), 'Could not refresh the catalog. Cached update to version 1.1.0 is available.');
});

test('updates that need a newer BillCraft are reported separately from failures', async () => {
  const publisher = 'billcraft-exporters';
  const blocked = { version: '2.0.0', minimum: '2.9.0' };
  const message = 'Version 2.0.0 requires BillCraft 2.9.0 or later';
  let reply = { latest_version: null, blocked_update: blocked };
  const app = harness('all', { ...catalogs, [publisher]: { plugins: [], updates: {}, blocked_updates: { installed: blocked } } },
    async () => reply);
  app.context.S.pluginSources = [...sources, { id: publisher, name: 'BillCraft Plugins', source_type: 'index' }];
  app.context.S.plugins[0].source_category = publisher;
  app.context.S.plugins.push({ id: 'custom', name: 'Custom plugin', version: '1', source_category: 'custom/id', source_file: 'custom.zip' });

  await app.context.checkAllPluginUpdates();
  const result = text(app.context.pluginsPage());
  assert.match(result, /0 updates available, 0 up to date, 0 failed/);
  assert.ok(result.includes(`Installed plugin: ${message}`));
  assert.ok(result.includes(`Custom plugin: ${message}`));
  // The list of updates names the official one, so the check does not repeat it.
  app.pending({ blocked: [{ id: 'installed', name: 'Installed plugin', organization: { id: 'org', name: 'My Company' }, ...blocked }] });
  await app.context.loadPendingPlugins();
  assert.equal(text(app.context.pluginsPage()).split(`Installed plugin: ${message}`).length, 2);

  const checkOne = async () => click(nodes(await menu(app, app.context.pluginsPage(), 'Installed plugin')).find((node) => node.children.includes('Check for update')));
  await checkOne();
  assert.equal(app.messages.at(-1), message);
  reply = { latest_version: '1.1.0', blocked_update: blocked };
  await checkOne();
  assert.equal(app.messages.at(-1), `Version 1.1.0 available · ${message}`);
  assert.deepEqual(app.errors, []);
});

test('included exporters have no plugin menu and conflicts are explained', async () => {
  const app = harness();
  app.context.S.plugins = [
    { id: 'included:billcraft-folder', name: 'Folder', kind: 'exporter', version: '1.0.1', included: true, source_category: 'included',
      source_file: '', file_path: 'Included with BillCraft', definition: { id: 'billcraft-folder', wasmAbiVersion: 1 } },
  ];
  let tree = app.context.pluginsPage('exporter');
  const row = () => nodes(tree).find((node) => node.attrs?.class === 'rowi plugin-row');
  assert.match(text(row()), /Included with BillCraft/);
  const labels = (tree) => nodes(tree).filter((node) => node.tag === 'button').flatMap((node) => node.children);
  assert.deepEqual(labels(row()), ['Add destination']);
  assert.equal(nodes(tree).find((node) => node.children.includes('Check for updates')).attrs.disabled, true);
  await app.context.checkAllPluginUpdates();
  assert.ok(app.calls.every((call) => !call.path.endsWith('/check')));

  const copy = { id: 'copy', name: 'Folder copy', kind: 'exporter', version: '1', latest_version: '2', source_category: 'custom/id',
    source_file: 'copy.zip', file_path: '/copy.zip', conflict: 'The plugin ID is reserved', replaced: true, definition: { id: 'billcraft-folder', wasmAbiVersion: 1 } };
  app.context.S.plugins = [copy];
  tree = app.context.pluginsPage('exporter');
  assert.match(text(row()), /The plugin ID is reserved/);
  assert.deepEqual(labels(row()), ['•••']);
  assert.deepEqual(labels(await menu(app, tree, 'Folder copy')), ['Delete']);
  await app.context.checkAllPluginUpdates();
  assert.ok(app.calls.every((call) => !call.path.endsWith('/check')));

  // An exporter with the ID of an included plugin of another kind still runs.
  app.context.S.plugins = [{ ...copy, replaced: false, definition: { ...copy.definition, id: 'billcraft-local-ocr' } }];
  tree = app.context.pluginsPage('exporter');
  assert.ok(labels(row()).includes('Add destination'));

  // A conflicting collector still runs, so it can still be updated.
  app.context.S.plugins = [{ ...copy, replaced: false, kind: 'invoice-collector', definition: { id: 'billcraft-folder' } }];
  tree = app.context.pluginsPage();
  assert.ok(labels(await menu(app, tree, 'Folder copy')).includes('Check for update'));
});

test('a provider plugin saves and removes its API key without showing it', async () => {
  const provider = { id: 'register', name: 'Register', package_revision: 'r1', active: false, accepts_credential: true,
    credential_source: null, capabilities: { policy: { charge: null } }, host_capability: { kind: 'https_endpoints', endpoints: [] } };
  const app = harness();
  const calls = [];
  Object.assign(app.context, {
    currentOrg: 'org',
    checkbox: (label, checked) => ({ ...app.context.h('label', {}, label), input: { checked } }),
    api: async (method, path, body) => {
      if (method === 'GET') return [provider];
      calls.push({ method, path, body: JSON.parse(JSON.stringify(body)) });
      return { ...provider, credential_source: body.credential ? 'saved' : null };
    },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('// The setup page of a data provider.'), source.indexOf('const SUPPLIER_STATUS =')), app.context);
  let control;
  const open = async () => { control = app.context.supplierSetup({ id: 'register', version: '1' }); await app.settle(); };
  await open();
  const find = (tag, label) => nodes(control).find((node) => node.tag === tag && (node.children.includes(label) || node.attrs['aria-label'] === label));

  await click(find('button', 'Save'));
  assert.equal(calls.length, 0);
  const status = () => nodes(control).find((node) => node.attrs.role === 'status').textContent;
  assert.equal(status(), 'Enter the API key.');

  find('input', 'API key').value = ' test-key ';
  await click(find('button', 'Turn on'));
  assert.equal(calls.length, 0);
  assert.equal(status(), 'Save the API key first.');
  await click(find('button', 'Save'));
  assert.deepEqual(calls.pop(), { method: 'PUT', path: '/api/supplier-providers/register/credential', body: { package_revision: 'r1', credential: 'test-key' } });
  assert.equal(find('input', 'API key').value, '');
  assert.equal(find('input', 'API key').attrs.placeholder, 'Saved. Enter a new one to replace it.');

  await click(find('button', 'Remove API key'));
  assert.equal(calls.pop().body.credential, null);
  assert.equal(find('button', 'Remove API key'), undefined);

  Object.assign(provider, { credential_outdated: true });
  await open();
  assert.match(text(control), /endpoints changed, so the saved API key is not used/);
  assert.ok(find('button', 'Remove API key'));
  Object.assign(provider, { accepts_credential: false });
  await open();
  await click(find('button', 'Remove saved credential'));
  assert.equal(calls.pop().body.credential, null);
});

test('a provider with terms activates only through its confirmed dialog', async () => {
  const provider = { id: 'register', name: 'Register', package_revision: 'r1', active: false, accepts_credential: true, credential_source: null,
    terms: { url: 'https://registry.example/terms', notice: 'Needs an account.', checkedOn: '2026-12-20' }, terms_accepted_at: null,
    capabilities: { policy: { charge: null } },
    host_capability: { kind: 'https_endpoints', endpoints: [{ name: 'lookup', method: 'POST', url: 'https://registry.example/search', content_type: 'application/json' }] } };
  const app = harness();
  const calls = [], dialogs = [], focused = [];
  const { h } = app.context;
  Object.assign(app.context, {
    currentOrg: 'org', fmtDate: (value) => value, fmtTime: (value) => value,
    h: (...args) => { const node = h(...args); node.focus = () => focused.push(node); return node; },
    checkbox: (label, checked) => ({ ...app.context.h('label', {}, label), input: { checked } }),
    modal: (title, body, actions, wide, dismiss, options) => dialogs.push({ title, body: h('div', {}, body), action: actions[0], options }),
    api: async (method, path, body) => {
      if (method === 'GET') return [provider];
      calls.push(JSON.parse(JSON.stringify(body)));
      return { ...provider, active: true, terms_accepted_at: '2026-12-27T10:00:00Z' };
    },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const supplierTermsLink ='), source.indexOf('const SUPPLIER_STATUS =')), app.context);
  const control = app.context.supplierSetup({ id: 'register', version: '1' });
  await app.settle();
  const button = (label) => nodes(control).find((node) => node.tag === 'button' && node.children.includes(label));
  const status = () => nodes(control).find((node) => node.attrs.role === 'status');

  await click(button('Turn on'));
  assert.equal(status().textContent, 'Tick “Show results in invoice review” first.');
  nodes(control).find((node) => node.input).input.checked = true;
  await click(button('Turn on'));
  assert.equal(status().textContent, 'Save the API key first.');
  provider.credential_source = 'saved';
  await click(button('Turn on'));
  assert.equal(calls.length, 0);
  const [dialog] = dialogs;
  assert.equal(dialog.title, 'Service terms for Register');
  assert.equal(dialog.options.nativeDialog, true);
  assert.equal(dialog.action.confirm.checked, false);
  for (const shown of [/Needs an account\./, /https:\/\/registry\.example\/terms/, /2026-12-20/, /POST https:\/\/registry\.example\/search/]) {
    assert.match(text(dialog.body), shown);
  }

  app.context.currentOrg = 'other';
  await assert.rejects(dialog.action.onclick(() => {}), /organization changed/);
  assert.equal(calls.length, 0);
  app.context.currentOrg = 'org';
  await dialog.action.onclick(() => {});
  assert.deepEqual(calls.pop(), { enabled: true, package_revision: 'r1', allow_transient_evidence: true, monthly_limit: null, accept_terms: true });
  assert.equal(focused.at(-1), status());
  assert.match(text(control), /Terms accepted 2026-12-27/);

  await click(button('Save options'));
  assert.equal(dialogs.length, 1);
  assert.equal('accept_terms' in calls.pop(), false);
});

test('installing or importing a package with terms waits for the confirmed dialog', async () => {
  const sha256 = 'a'.repeat(64);
  const app = harness('official', { official: { plugins: [{ file: 'plugins-v2/register.zip', name: 'Register', kind: 'supplier-data-provider', version: '1.0.0', sha256 }] } });
  const { h } = app.context;
  const review = { name: 'Register', version: '1.0.0', package_revision: 'reviewed',
    terms: { url: 'https://registry.example/terms', notice: 'Needs an account.', checkedOn: '2026-12-20' },
    host_capability: { kind: 'https_endpoints', endpoints: [{ name: 'lookup', method: 'POST', url: 'https://registry.example/search', content_type: 'application/json' }] } };
  const calls = [], dialogs = [];
  const { api } = app.context;
  Object.assign(app.context, {
    fmtDate: (value) => value,
    checkbox: (label, checked) => ({ ...h('label', {}, label), input: { checked } }),
    modal: (title, body, actions, wide, dismiss, options) => dialogs.push({ title, body: h('div', {}, body), action: actions[0], options }),
    api: async (method, path, body) => {
      if (method === 'GET') return api(method, path, body);
      calls.push({ path, body: JSON.parse(JSON.stringify(body)) });
      if (!body.accept_terms) throw Object.assign(new Error('Confirm the service terms'), { data: { terms_review: review } });
      return { id: 'register', kind: 'supplier-data-provider', definition: { kind: 'supplier-data-provider' } };
    },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const supplierTermsLink ='), source.indexOf('// The setup page of a data provider.')), app.context);
  app.context.pluginsPage('provider');
  await app.settle();
  const tree = app.context.pluginsPage('provider');
  const button = (label) => nodes(tree).find((node) => node.tag === 'button' && node.children.includes(label));

  const selected = { source: 'official', file: 'plugins-v2/register.zip', version: '1.0.0', sha256 };
  await click(button('Install'));
  assert.deepEqual(calls, [{ path: '/api/plugins/install', body: selected }]);
  assert.deepEqual(app.messages, []);
  const dialog = dialogs.pop();
  assert.equal(dialog.title, 'Service terms for Register');
  assert.equal(dialog.action.label, 'Confirm and install');
  assert.equal(dialog.action.pending, 'Installing…');
  assert.equal(dialog.action.confirm.checked, false);
  assert.equal(dialog.options.returnFocus, button('Install'));
  for (const shown of [/Needs an account\./, /https:\/\/registry\.example\/terms/, /2026-12-20/, /POST https:\/\/registry\.example\/search/]) {
    assert.match(text(dialog.body), shown);
  }
  // Canceling only closes the dialog, so nothing else is sent until its action runs.
  let closed = 0;
  await dialog.action.onclick(() => { closed += 1; });
  assert.equal(closed, 1);
  assert.deepEqual(calls.pop().body, { ...selected, accept_terms: true, package_revision: 'reviewed' });
  assert.deepEqual(app.messages, ['Plugin installed']);

  await click(button('Add from URL'));
  const importer = dialogs.pop();
  nodes(importer.body).find((node) => node.tag === 'input').value = 'https://packages.example/register.zip';
  await importer.action.onclick();
  await dialogs.pop().action.onclick(() => {});
  assert.deepEqual(calls.pop(), { path: '/api/plugins/import',
    body: { url: 'https://packages.example/register.zip', accept_terms: true, package_revision: 'reviewed' } });
  assert.deepEqual(app.messages, ['Plugin installed', 'Plugin added']);
  assert.deepEqual(app.errors, []);
});

test('the list shows whether providers and ERP plugins are set up', async () => {
  const app = harness();
  const wasm = { wasmAbiVersion: 1 };
  app.context.S.plugins = [
    { id: 'p1', name: 'Active register', kind: 'supplier-data-provider', version: '1', definition: wasm },
    { id: 'p2', name: 'New register', kind: 'supplier-data-provider', version: '1', definition: wasm },
    { id: 'e1', name: 'First ERP', kind: 'financial-integration', version: '1', definition: { id: 'first', ...wasm } },
    { id: 'e2', name: 'Second ERP', kind: 'financial-integration', version: '1', definition: { id: 'second', ...wasm } },
    { id: 'e3', name: 'Third ERP', kind: 'financial-integration', version: '1', definition: { id: 'third', ...wasm } },
  ];
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const erpConnectionOf ='), source.indexOf('// The setup page of an ERP plugin.')), app.context);
  const { api } = app.context;
  app.context.api = async (method, path, body) => path === '/api/supplier-providers' ? [{ id: 'p1', active: true }, { id: 'p2', active: false, credential_source: null }]
    : path === '/api/erp-connection' ? { connection: { package: 'second', status: 'approval_required' }, parked: [{ package: 'third', status: 'disabled' }], adapters: [] } : api(method, path, body);
  const tree = app.context.pluginsPage();
  await app.settle();
  const row = (name) => nodes(tree).find((node) => node.attrs.class === 'rowi plugin-row' && text(node).includes(name));
  const link = (name) => nodes(row(name)).find((node) => node.tag === 'a');
  assert.match(text(row('Active register')), /On Settings/);
  assert.match(text(row('New register')), /Not set up Set up/);
  assert.match(text(row('First ERP')), /Not set up Set up/);
  assert.match(text(row('Second ERP')), /Needs approval Settings/);
  assert.match(text(row('Third ERP')), /Off Settings/);
  assert.equal(link('First ERP').attrs.href, '#/settings/plugin/e1');
});

test('links to the former plugin pages open the matching filter', () => {
  const context = vm.createContext({ ...require('./language.cjs'), ...require('./roles.cjs') });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function settingsRoute('), source.indexOf('const SETTINGS_TITLES =')), context);
  const route = (...args) => JSON.parse(JSON.stringify(context.settingsRoute(...args)));
  assert.deepEqual(route('provider-plugins'), ['plugins', 'provider']);
  assert.deepEqual(route('exporter-plugins', 'billcraft-webhook'), ['plugins', 'exporter', 'billcraft-webhook']);
  assert.deepEqual(route('plugins', 'erp').slice(0, 2), ['plugins', 'erp']);
});

test('text recognition plugins are listed like the others and show which one is on', async () => {
  const ocr = { plugin: 'azure', enabled: true, key_configured: false };
  const app = harness('all', { ...catalogs, ocr });
  app.context.S.plugins = ['mistral', 'azure'].map((id) => ({ id, name: id, version: '1', kind: 'ocr-provider', source_file: `plugins-v2/${id}.zip`, file_path: id, definition: { id, kind: 'ocr-provider', wasmAbiVersion: 1 } }));
  await app.context.loadPluginStates();
  const view = app.context.pluginsSettings('ocr');
  await app.settle();
  const rows = nodes(view).filter((node) => node.attrs.class === 'rowi plugin-row').map(text);
  assert.equal(rows.length, 2);
  assert.match(rows[0], /mistral.*Text recognition.*Off/);
  assert.match(rows[1], /azure.*Key missing/);
  assert.ok(nodes(view).some((node) => node.attrs.href === '#/settings/plugin/azure'));
});

test('configured plugins that are not installed are listed first and can be installed', async () => {
  const app = harness('all', { ...catalogs, official: { plugins: [{ file: 'shop.json', name: 'Shop', location: '/official/shop.json', version: '2' },
    { file: 'plugins-v2/reader.zip', name: 'Reader', kind: 'ocr-provider', location: '/official/reader.zip', version: '1' },
    { file: 'plugins-v2/erp-x.zip', name: 'ERP X', kind: 'financial-integration', location: '/official/erp-x.zip', incompatibility: 'Requires BillCraft 9' }] } });
  app.context.S.state.missingPlugins = [
    { kind: 'collector', id: 'shop', used_by: [{ id: 'i1', name: 'My shop' }], needed: true },
    { kind: 'erp', id: 'erp-x', used_by: [], needed: true }, { kind: 'ocr', id: 'reader', used_by: [], needed: true }, { kind: 'exporter', id: 'gone', used_by: [{ id: 'd1', name: 'Archive' }], needed: false }];
  const page = (...args) => nodes(app.context.pluginsPage(...args)).filter((node) => node.attrs.class === 'rowi plugin-row' && text(node).includes('Not installed'));
  page();
  await app.settle();
  const [shop, erp, ocr, gone] = page();
  assert.match(text(shop), /Shop .*Used by My shop/);
  assert.match(text(erp), /ERP X .*Requires BillCraft 9/);
  assert.match(text(ocr), /Reader .*Text recognition/);
  // There it can be turned off.
  assert.ok(nodes(ocr).some((node) => node.attrs.href === '#/settings/plugin/reader'));
  assert.match(text(gone), /gone .*Used by Archive.*sources do not have this plugin/);
  const installs = [shop, erp, ocr, gone].map((row) => nodes(row).find((node) => node.tag === 'button'));
  assert.deepEqual(installs.map(Boolean), [true, false, true, false]);
  await click(installs[0]);
  assert.deepEqual(app.calls.at(-1), { method: 'POST', path: '/api/plugins/install', body: { source: 'official', file: 'shop.json', version: '2' } });
  assert.equal(page('exporter').length, 1);
  assert.equal(page('collector', 'shop').length, 1);
  assert.equal(page('provider').length, 0);
});

test('a missing plugin is found by its package ID, not by the name of its file', async () => {
  const app = harness('all', { ...catalogs, official: { plugins: [
    { file: 'shop.json', id: 'other', name: 'Other', location: '/official/shop.json' }, { file: 'renamed.json', id: 'shop', name: 'Shop', location: '/official/renamed.json' }] } });
  app.context.S.state.missingPlugins = [{ kind: 'collector', id: 'shop', used_by: [], needed: true }];
  app.context.pluginsPage();
  await app.settle();
  const row = nodes(app.context.pluginsPage()).find((node) => node.attrs.class === 'rowi plugin-row' && text(node).includes('Not installed'));
  await click(nodes(row).find((node) => node.tag === 'button'));
  assert.equal(app.calls.at(-1).body.file, 'renamed.json');
});

test('every type filter also applies to the available plugins', async () => {
  const kinds = { collector: 'invoice-collector', provider: 'supplier-data-provider', erp: 'financial-integration', ocr: 'ocr-provider', exporter: 'exporter' };
  const plugins = Object.entries(kinds).map(([type, kind]) => ({ file: `plugins-v2/${type}.zip`, name: `Store ${type}`, kind, location: `/${type}.zip`, version: '1' }));
  const app = harness('official', { ...catalogs, official: { plugins } });
  await app.settle();
  for (const type of Object.keys(kinds)) {
    const cards = nodes(app.context.pluginsSettings(type)).filter((node) => node.attrs.class === 'rowi plugin-card');
    assert.equal(cards.length, 1, type);
    assert.match(text(cards[0]), new RegExp(`Store ${type}`));
    assert.ok(nodes(cards[0]).some((node) => node.children.includes('Install')));
  }
});

test('updating a plugin keeps the scroll position and the shown catalog', async () => {
  const source = fs.readFileSync('web/app.js', 'utf8');
  const cut = (from, to) => source.slice(source.indexOf(from), source.indexOf(to));
  const update = { installed: '1', version: '2', sha256: 'a' };
  const reply = { plugins: [], updates: { shop: update } };
  let page = { scrollTop: 640 }, action, shown, listed;
  const context = vm.createContext({ ...require('./language.cjs'), ...require('./roles.cjs'), currentOrg: 'org',
    document: { querySelectorAll: (selector) => selector.startsWith('.main') ? [page] : [] }, h: () => ({}), toast() {}, fail(error) { throw error; }, reload: async () => {},
    modal: (title, body, actions) => { [action] = actions; },
    api: async (method, path) => path.includes('/preview') ? { diff: '', version: '2', token: 't' } : path.endsWith('/pending') ? { updates: [], steps: [], blocked: [] } : {},
  });
  // Drawing the page replaces its scroller.
  context.render = () => { page = { scrollTop: 0 }; shown = vm.runInContext('pluginCatalogs.get("index")', context); listed = vm.runInContext('pendingPlugins', context); };
  vm.runInContext(cut('function renderInPlace(', 'function renderWithSearchFocus(') + cut('const pluginCatalogs =', '// Installs a package, first asking') + cut('async function previewPlugin(', 'async function managePluginSources('), context);
  context.reply = reply;
  vm.runInContext('pluginCatalogs.set("index", reply)', context);
  await context.previewPlugin({ id: 'shop', name: 'Shop', source_category: 'index' }, 'update', update);
  await action.onclick();
  assert.equal(page.scrollTop, 640);
  // A page without its catalog would be shorter and could not stay where it was.
  assert.ok(shown && !shown.loading);
  assert.equal(listed.updates.length, 0, 'the installed update is no longer listed');
});

const erpUpdate = update('erp', { name: 'ERPNext', kind: 'erp', plugin_kind: 'financial-integration', sha256: 'b'.repeat(64) });
const button = (tree, label) => nodes(tree).find((node) => node.tag === 'button' && node.children.includes(label));

test('Update all installs every update except those of edited plugins and goes on after a failure', async () => {
  const app = harness('official', { ...catalogs, pending: { updates: [update('broken', { name: 'Broken' }), update('edited', { name: 'Edited', edited: true }), erpUpdate] } });
  app.context.S.plugins.push({ id: 'broken', name: 'Broken', version: '1' }, { id: 'edited', name: 'Edited', version: '1', is_modified: true },
    { id: 'erp', name: 'ERPNext', version: '1', kind: 'financial-integration', definition: { id: 'erpnext' } });
  const calls = [];
  const original = app.context.api;
  app.context.api = async (method, path, body, org) => {
    if (path.includes('/broken/')) throw new Error('Signature is invalid');
    if (path.includes('/preview') || path.endsWith('/update')) { calls.push([method, path, body && { ...body }, org]); return { version: '2', token: 't' }; }
    return original(method, path, body);
  };
  await app.settle();
  let page = app.context.pluginsPage();
  assert.match(text(page), /Pauses until you approve it again/);
  assert.match(text(page), /You edited this plugin/);
  await click(button(page, 'Update all 2'));
  assert.deepEqual(calls, [
    ['GET', `/api/plugins/erp/preview?operation=update&version=2&sha256=${erpUpdate.sha256}`, undefined, 'org'],
    ['POST', '/api/plugins/erp/update', { version: '2', token: 't' }, 'org'],
  ]);
  assert.deepEqual(app.messages, ['ERPNext updated']);
  assert.match(text(app.context.pluginsPage()), /Broken: Signature is invalid/);
});

test('an update is not installed if another version appeared since it was listed', async () => {
  const app = harness();
  const posts = [];
  app.context.api = async (method, path) => {
    if (method === 'POST') posts.push(path);
    return path.includes('/preview') ? { version: '3', token: 't' } : { updates: [], steps: [], blocked: [] };
  };
  const listed = update('installed');
  await app.context.updatePlugins([listed]);
  // The error goes away with the update that it is about.
  assert.doesNotMatch(text(app.context.pluginsPage()), /The available version changed/);
  app.context.api = async (method, path) => path.includes('/preview') ? { version: '3', token: 't' } : { updates: [listed], steps: [], blocked: [] };
  await app.context.updatePlugins([listed]);
  assert.match(text(app.context.pluginsPage()), /The available version changed/);
  app.context.api = async (method, path) => {
    if (method === 'POST') posts.push(path);
    return path.includes('/preview') ? { version: '2', token: 't', edited: true } : { updates: [listed], steps: [], blocked: [] };
  };
  await app.context.updatePlugins([listed]);
  assert.match(text(app.context.pluginsPage()), /Somebody edited this plugin/);
  assert.deepEqual(posts, []);
});

test('a finished update does not draw another page again', async () => {
  const app = harness();
  let draws = 0, page = 'plugins';
  app.context.renderInPlace = () => { draws++; };
  app.context.parts = () => ['settings', page];
  app.context.api = async (method, path) => { page = 'plugin'; return path.includes('/preview') ? { version: '2', token: 't' } : { updates: [], steps: [], blocked: [] }; };
  await app.context.updatePlugins([update('installed')]);
  assert.equal(draws, 1, 'only when it starts');
});

test('a connection that somebody approved meanwhile is not reported as off', async () => {
  const app = harness();
  app.context.erpConnectionOf = (overview) => overview.connection;
  app.context.api = async (method, path) => {
    assert.equal(method, 'GET');
    return path.startsWith('/api/plugins/pending') ? { updates: [], steps: [], blocked: [] } : { connection: { status: 'enabled' }, adapters: [] };
  };
  await app.context.turnOffStep({ id: 'erp', package: 'erpnext', name: 'ERPNext', kind: 'erp', organization: { id: 'org', name: 'My Company' } });
  await app.settle();
  assert.deepEqual(app.messages, ['This connection no longer waits for an approval']);
});

test('an ERP approval shows the requests and applies to the organization of the step', async () => {
  const step = { id: 'erp', package: 'erpnext', name: 'ERPNext', version: '2', kind: 'erp', organization: { id: 'second', name: 'Second Company' }, destination: null };
  const app = harness('official', { ...catalogs, pending: { steps: [step] } });
  const connection = { package: 'erpnext', status: 'approval_required', revision: 'r1', copies: false, origin: 'https://erp.example.com/' };
  const calls = [], dialogs = [];
  Object.assign(app.context, {
    erpConnectionOf: (overview) => overview.connection,
    erpRequests: (adapter, origin) => adapter.endpoints.map((path) => ['Request', origin + path]),
    modal: (title, body, actions) => dialogs.push({ body: app.context.h('div', {}, body), actions }),
    api: async (method, path, body, org) => {
      if (path === '/api/plugins/pending') return { updates: [], steps: calls.length ? [] : [step], blocked: [] };
      if (!path.startsWith('/api/erp-connection')) return {};
      if (method === 'PUT') calls.push([path, { ...body }, org]);
      else assert.equal(org, 'second');
      return { connection, adapters: [{ id: 'erpnext', package_revision: 'p2', endpoints: ['api/new'] }] };
    },
  });
  await app.context.loadPendingPlugins();
  const page = app.context.pluginsPage();
  assert.match(text(page), /Finish these updates/);
  await click(button(page, 'Approve and turn on'));
  assert.equal(calls.length, 0, 'nothing is approved before the requests are shown');
  assert.match(text(dialogs[0].body), /https:\/\/erp\.example\.com\/api\/new/);
  await dialogs[0].actions[0].onclick();
  await app.settle();
  assert.deepEqual(calls, [['/api/erp-connection/enabled', { enabled: true, revision: 'r1', package_revision: 'p2', copies: false, turns_off: null }, 'second']]);
  assert.doesNotMatch(text(app.context.pluginsPage()), /Finish these updates/);
});

test('a slow catalog does not hold back saved answers, and no answer from before a change is shown', async () => {
  const app = harness();
  await app.settle();
  const answers = [];
  app.context.api = () => new Promise((resolve) => answers.push((name) => resolve({ updates: [], steps: [{ id: 'erp', kind: 'erp', version: '2', organization: { id: 'org', name: 'My Company' }, name }], blocked: [] })));
  const shown = () => vm.runInContext('pendingPlugins.steps[0]?.name', app.context);
  const load = app.context.loadPendingPlugins;
  load(); load();
  answers[0]('first');
  await app.settle();
  load({ fetch: true });
  assert.equal(shown(), 'first');
  answers[1]('second');
  await app.settle();
  assert.equal(shown(), 'second');
  load({ changed: true });
  answers[2]('fetched before the change');
  await app.settle();
  assert.equal(shown(), 'second');
  answers[3]('after the change');
  await app.settle();
  assert.equal(shown(), 'after the change');
});

test('dialogs change the plugin of the organization in which they were opened', async () => {
  const source = fs.readFileSync('web/app.js', 'utf8');
  const cut = (from, to) => source.slice(source.indexOf(from), source.indexOf(to));
  const calls = [];
  let action, confirmTerms, refuse = true;
  const context = vm.createContext({ ...require('./language.cjs'), ...require('./roles.cjs'), currentOrg: 'org', h: () => ({ value: '{}' }), parts: () => [], refreshPlugins: async () => {}, fail(error) { throw error; },
    pluginPath: (p) => `/api/plugins/${p.id}`,
    confirmBox: (title, message, label, run) => { action = run; },
    modal: (title, body, [button]) => { action = button.onclick; },
    supplierTermsDialog: (review, label, run) => { confirmTerms = run; },
    api: async (method, path, body, org) => {
      calls.push([method, path, org]);
      if (path.endsWith('/install') && refuse) { refuse = false; throw Object.assign(new Error('Terms'), { data: { terms_review: {} } }); }
      return {};
    },
  });
  vm.runInContext(cut('async function installPlugin(', 'const installedPlugin =') + cut('function deletePlugin(', '// Plugins that the settings of the organization need') + cut('function editPlugin(', 'const INVOICE_VENDOR_FIELDS'), context);
  const elsewhere = async (open, confirm) => {
    context.currentOrg = 'org';
    await open();
    context.currentOrg = 'second';
    await confirm();
  };
  const plugin = { id: 'shop', name: 'Shop' };
  await elsewhere(() => context.deletePlugin(plugin), () => action());
  await elsewhere(() => context.editPlugin({}, plugin), () => action());
  await elsewhere(() => context.installPlugin('/api/plugins/install', {}, async () => {}), () => confirmTerms(() => {}));
  refuse = true;
  vm.runInContext('let pluginUpdateCheck = null, pluginUpdating = null;', context);
  Object.assign(context, { S: { orgs: [], plugins: [] }, pluginCheckable: () => false, managePluginSources() {}, pluginType() {}, isInvoiceCollector() {}, inp: () => ({ value: 'https://plugin.test' }), field() {}, pluginButton: (label, open) => { if (label === 'Add from URL') context.addFromUrl = open; } });
  vm.runInContext(cut('function pluginActions(', 'function pluginsSettings('), context);
  context.pluginActions();
  await elsewhere(() => context.addFromUrl(), () => action());
  assert.deepEqual(calls.splice(4), [['POST', '/api/plugins/import', 'org']]);
  assert.deepEqual(calls, [
    ['DELETE', '/api/plugins/shop', 'org'], ['PUT', '/api/plugins/shop', 'org'],
    ['POST', '/api/plugins/install', 'org'], ['POST', '/api/plugins/install', 'org'],
  ]);
});

test('the result of a check is shown only for the organization that was checked', async () => {
  const app = harness('all', catalogs, async () => ({ latest_version: null }));
  await app.context.checkAllPluginUpdates();
  const shown = () => /up to date/.test(text(app.context.pluginsPage()));
  assert.ok(shown());
  app.context.currentOrg = 'second';
  assert.ok(!shown());
  app.context.currentOrg = 'org';
  assert.ok(shown());
});

test('one row updates a plugin in all organizations, or only in the selected one', async () => {
  const second = { id: 'second', name: 'Second Company' };
  const erp = { ...erpUpdate, kind: null };
  const updates = [update('shop', { name: 'Shop' }), erpUpdate, update('shop', { name: 'Shop', organization: second }), { ...erp, organization: second },
    update('mine', { name: 'Mine', edited: true, organization: second })];
  const app = harness('official', { ...catalogs, pending: { updates } });
  app.context.S.orgs.push(second);
  await app.settle();
  let calls = [];
  app.context.api = async (method, path, body, org) => {
    if (path.endsWith('/pending')) return { updates, steps: [], blocked: [] };
    if (path.includes('/shop/') && org === 'second') throw new Error('No connection');
    if (method === 'POST') calls.push([path, org]);
    return { version: '2', token: 't', diff: '' };
  };
  let page = app.context.pluginsPage();
  assert.match(text(page), /My Company, Second Company/);
  assert.match(text(page), /Pauses in My Company until you approve it again/, 'only where it is used');
  assert.match(text(page), /You edited this plugin/);
  await click(button(page, 'Update all 2'));
  assert.deepEqual(calls, [['/api/plugins/erp/update', 'org'], ['/api/plugins/erp/update', 'second'], ['/api/plugins/shop/update', 'org']]);
  page = app.context.pluginsPage();
  assert.match(text(page), /Shop in Second Company: No connection/);

  calls = [];
  await click(button(page, 'My Company'));
  page = app.context.pluginsPage();
  assert.doesNotMatch(text(page), /Second Company|You edited this plugin/);
  await click(button(page, 'Update all 2'));
  assert.deepEqual(calls, [['/api/plugins/erp/update', 'org'], ['/api/plugins/shop/update', 'org']]);
});

test('an update is installed elsewhere only with the changes that the person reviewed', async () => {
  const app = harness();
  const posts = [];
  app.context.api = async (method, path, body, org) => {
    if (method === 'POST') posts.push(org);
    return path.endsWith('/pending') ? { updates: [], steps: [], blocked: [] } : { version: '2', token: 't', diff: org === 'org' ? 'seen' : 'other' };
  };
  await app.context.updatePlugins([update('installed'), update('installed', { organization: { id: 'second', name: 'Second Company' } })], 'seen');
  assert.deepEqual(posts, ['org']);
});

test('a collector that somebody wrote can be copied, and replaces another one only after a look', async () => {
  const app = harness('all', catalogs);
  app.context.S.orgs.push({ id: 'second', name: 'Second Company' });
  app.context.S.plugins.push({ id: 'mine', name: 'Mine', version: '1', source_category: 'local', definition: {} });
  const names = async (name) => text(await menu(app, app.context.pluginsPage(), name));
  assert.doesNotMatch(await names('Installed plugin'), /Copy to another/, 'its source has it');
  const calls = [], dialogs = [];
  app.context.sel = (value) => ({ value, children: [] });
  app.context.modal = (title, body, [action]) => dialogs.push({ title, text: text({ children: body.flat() }), run: action.onclick });
  app.context.api = async (method, path, body, org) => {
    if (path.endsWith('/pending')) return { updates: [], steps: [], blocked: [] };
    calls.push([path, { ...body }, org]);
    return body.token ? { plugin: {} } : { replace: { token: 't', diff: '+ new', edited: true } };
  };
  app.context.copyPlugin(app.context.S.plugins.at(-1));
  app.context.currentOrg = 'second';
  await dialogs[0].run();
  assert.equal(dialogs[1].title, 'Replace Mine in Second Company?');
  assert.match(dialogs[1].text, /edited it/);
  await dialogs[1].run();
  assert.deepEqual(calls, [
    ['/api/plugins/mine/copy', { organization: 'second', token: undefined }, 'org'],
    ['/api/plugins/mine/copy', { organization: 'second', token: 't' }, 'org'],
  ]);
  assert.deepEqual(app.messages, ['Mine copied to Second Company']);
  app.context.currentOrg = 'org';
  assert.match(await names('Mine'), /Copy to another organization/);
});

test('a check for updates covers the organizations of the list', async () => {
  const app = harness('all', catalogs);
  const second = { id: 'second', name: 'Second Company' };
  app.context.S.orgs.push(second);
  app.context.S.pluginSources = [...sources, { id: 'index', name: 'BillCraft Plugins', source_type: 'index' }];
  const checks = [];
  app.context.api = async (method, path, body, org) => {
    if (path.endsWith('/check')) { checks.push([path, org]); if (org === 'second') throw new Error('No connection'); return {}; }
    if (path.startsWith('/api/plugins/catalog?source=index')) { checks.push([path, org]); return { plugins: [], updates: { official: '2' } }; }
    if (path === '/api/plugins') return [{ id: 'official', name: 'Official', source_category: 'index', source_file: 'official.zip' }, { id: 'theirs', name: 'Theirs', source_category: 'git', source_file: 'theirs.json' }, { id: 'own', name: 'Own', source_category: 'local' }];
    return { updates: [], steps: [], blocked: [], plugins: [] };
  };
  await app.context.checkAllPluginUpdates();
  assert.deepEqual(checks, [['/api/plugins/installed/check', 'org'], ['/api/plugins/catalog?source=index&refresh=true', 'second'], ['/api/plugins/theirs/check', 'second']]);
  assert.match(text(app.context.pluginsPage()), /Updates for 3 plugins: 1 updates available, 1 up to date, 1 failed/);
  checks.splice(0);
  assert.match(text(app.context.pluginsPage()), /Theirs in Second Company: No connection/);
  checks.length = 0;
  app.context.S.ui.pluginUpdatesHere = true;
  await app.context.checkAllPluginUpdates();
  assert.deepEqual(checks, [['/api/plugins/installed/check', 'org']]);
});

test('the choice of organizations appears only for what the page shows', async () => {
  const second = { id: 'second', name: 'Second Company' };
  const app = harness('all', { ...catalogs, pending: { updates: [update('shop', { name: 'Shop', organization: second })] } });
  app.context.S.orgs.push(second);
  app.context.pluginsPage();
  await app.settle();
  assert.match(text(app.context.pluginsPage()), /All organizations/);
  assert.doesNotMatch(text(app.context.pluginsPage('erp')), /All organizations|No updates in this organization/);
});

test('the page offers only what the rights of a person allow', async () => {
  const second = { id: 'second', name: 'Second Company' };
  const step = (kind) => ({ id: kind, package: kind, name: `The ${kind}`, version: '2', kind, organization: { id: 'org', name: 'My Company' }, destination: kind === 'exporter' ? { id: 'd', name: 'Folder' } : null });
  const open = async (rights) => {
    const app = harness('all', { ...catalogs, pending: { updates: [update('installed', { kind: 'erp' })], steps: [step('erp'), step('exporter')] } });
    Object.assign(app.context, { can: () => false, may: (right) => rights.includes(right) });
    app.context.S.orgs.push(second);
    app.context.S.plugins = [{ id: 'installed', name: 'Installed plugin', version: '1', source_category: 'official', source_file: 'shared.json', managed: true },
      { id: 'written', name: 'Written plugin', version: '1', managed: false }];
    app.context.pluginsPage();
    await app.settle();
    const page = app.context.pluginsPage();
    await app.settle();
    const labels = nodes(page).filter((node) => node.tag === 'button').map((node) => node.attrs['aria-label'] || text(node));
    return { app, page, labels };
  };
  const read = ['plugins:read'], change = [...read, 'plugins:change'], approve = [...change, 'plugins:approve'];
  const reads = await open(read);
  for (const label of ['Install', 'Update', 'Changes', 'Check for updates', 'Manage sources', 'Add integration', 'Approve and turn on', 'Confirm access', 'More actions for Installed plugin']) assert.ok(!reads.labels.includes(label), label);
  assert.match(text(reads.page), /An administrator, or somebody who may approve plugins, has to do this\./);

  const changes = await open(change);
  for (const label of ['Install', 'Update', 'Changes', 'Check for updates', 'More actions for Installed plugin']) assert.ok(changes.labels.includes(label), label);
  for (const label of ['Manage sources', 'Add from URL', 'New collector', 'Approve and turn on', 'More actions for Written plugin']) assert.ok(!changes.labels.includes(label), label);
  assert.match(text(changes.page), /until somebody with that right approves it again/);
  const items = nodes(await menu(changes.app, changes.page, 'Installed plugin')).filter((node) => node.tag === 'button').map(text);
  assert.deepEqual(items, ['Check for update', 'Delete']);

  const approves = await open(approve);
  assert.ok(approves.labels.includes('Approve and turn on'));
  for (const label of ['Turn off', 'Confirm access']) assert.ok(!approves.labels.includes(label), label);
  assert.match(text(approves.page), /An administrator has to do this\./);
});
