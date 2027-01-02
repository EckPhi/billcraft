const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const between = (from, to) => source.slice(source.indexOf(from), source.indexOf(to));

function harness(role) {
  const requests = [];
  const context = vm.createContext({ ...require('./language.cjs'),
    h: (tag, attrs, ...children) => ({ tag, attrs: attrs || {}, children }),
    localStorage: { setItem() {} }, applyTheme() {}, usesFullDocumentList: () => false, applyHash() {}, render() {},
    api: async (method, path) => { requests.push(path); return path === '/api/state' ? { orgId: 'org', role } : { theme: 'dark' }; },
  });
  vm.runInContext('let currentOrg = "org", invoiceResults = null;\n'
    + between('// ---------- who is signed in', 'async function switchOrg('), context);
  return { context, requests, run: (code) => vm.runInContext(code, context) };
}

test('each role can do what the one before it can', () => {
  const allowed = (role) => {
    const { run } = harness();
    run(`S.state = { role: ${JSON.stringify(role)} }`);
    return ['reader', 'editor', 'admin'].filter((needed) => run(`can("${needed}")`));
  };
  assert.deepEqual(allowed('reader'), ['reader']);
  assert.deepEqual(allowed('editor'), ['reader', 'editor']);
  assert.deepEqual(allowed('admin'), ['reader', 'editor', 'admin']);
});

test('people who may only read can use only the controls that show something', () => {
  const { context, run } = harness();
  const control = (reads) => ({ disabled: false, closest: () => reads });
  let changed;
  const controls = [control(false), control(true)];
  context.h = (tag, attrs, children) => ({ attrs, children, querySelectorAll: () => controls.filter((one) => !one.disabled) });
  context.MutationObserver = class { constructor(callback) { changed = callback; } observe() {} };
  run('S.state = { role: "reader" }');
  assert.equal(run('editable("fields")').attrs.class, 'read-only');
  controls.push(control(false));
  changed();
  assert.deepEqual(controls.map((one) => one.disabled), [true, false, true]);
  assert.equal(run('only("editor", "button")'), null);
  run('S.state = { role: "editor" }');
  assert.equal(run('editable("fields")')[0], 'fields');
  assert.equal(run('only("editor", "button")'), 'button');
});

test('the page does not ask for what only administrators may read', async () => {
  for (const [role, asked] of [['editor', false], ['admin', true]]) {
    const { context, requests, run } = harness(role);
    // Known from the sign-in, before the first state arrives.
    run(`account.role = "${role}"`);
    await context.reload();
    assert.equal(requests.includes('/api/plugin-sources'), asked, role);
    assert.equal(run('S.state.role'), role);
  }
});

test('a right opens its settings pages, and nothing else', () => {
  const { run } = harness();
  const pages = ['general', 'plugins', 'tags', 'export', 'people', 'server', 'backup', 'erp', 'erp-mappings', 'erp-sync', 'erp-vendors', 'erp-bank', 'constructor'];
  const opened = (role, rights) => {
    run(`S.state = ${JSON.stringify({ role, rights })}`);
    return pages.filter((page) => run(`opens("${page}")`));
  };
  assert.deepEqual(opened('editor', []), []);
  assert.equal(run('settingsStart()'), undefined);
  assert.deepEqual(opened('editor', ['rules:change']), ['tags']);
  assert.equal(run('settingsStart()'), '#/settings/tags');
  assert.equal(run('may("tags:change")'), false);
  assert.deepEqual(opened('editor', ['mappings:read', 'organizations:read']), ['general', 'erp-mappings', 'erp-sync', 'erp-vendors']);
  assert.deepEqual(opened('editor', ['plugins:read', 'plugins:change']), ['plugins']);
  // Integrations have pages of their own.
  assert.deepEqual(opened('editor', ['integrations:read']), []);
  assert.equal(run('settingsStart()'), undefined);
  run('S.integrations = [{ id: "mail" }]');
  assert.equal(run('settingsStart()'), '#/integration/mail');
  assert.deepEqual(opened('admin', []), pages);
  assert.equal(run('settingsStart()'), '#/settings/general');
});

/** The dialog for a person, with the choices on it. */
function personDialog(person) {
  const requests = [], selects = {};
  let save, settings;
  const element = (attrs = {}) => ({ ...attrs, hidden: false, value: '', focus() {} });
  const context = vm.createContext({ ...require('./language.cjs'), account: {}, render() {}, reload() {}, toast() {},
    S: { orgs: [{ id: 'org', name: 'House' }], state: {} }, ROLE_LABELS: { reader: 'Read only', editor: 'Editor', admin: 'Administrator' }, ROLE_HINTS: {},
    h: (tag, attrs, ...children) => { const made = element(attrs); if (children.some((child) => child?.title === 'Settings this person may change')) settings = made; if (attrs?.class === 'section-title') made.title = children[0]; return made; },
    rowItem: () => ({}), field: () => element(), secretField: () => ({}), inp: (value = '') => ({ ...element(), value }),
    checkbox: (label, checked) => ({ input: { checked, addEventListener() {} } }),
    sel: (value, options, attrs) => selects[attrs['aria-label']] = { value, options: [...options].map(([, label]) => label), onchange: attrs.onchange },
    modal: (title, body, actions) => { save = actions[0].onclick; },
    adminRequest: async (method, path, body) => requests.push(JSON.parse(JSON.stringify(body))),
  });
  vm.runInContext(between('/** The settings that an editor can get', '/** The outgoing mail server.'), context);
  context.personDialog(person, async () => {});
  return { selects, requests, save, hidden: () => settings.hidden };
}

test('an editor gets a right for each setting, and another role gets none', async () => {
  const rights = ['tags:change', 'mappings:read', 'organizations:change'];
  const { selects, requests, save, hidden } = personDialog({ id: 'anna', name: 'Anna', role: 'editor', all_organizations: false, organizations: ['org'], rights });
  assert.deepEqual(selects.Tags.options, ['Read', 'Change']);
  const shown = ['Tags', 'Tagging rules', 'ERP mappings and sync', 'Organizations'].map((label) => selects[label].value);
  assert.deepEqual(shown, ['1', '0', '1', '2']);
  assert.equal(hidden(), false);
  await save();
  assert.deepEqual(requests[0].rights, rights);
  selects['Tagging rules'].value = '1';
  selects.Organizations.value = '0';
  await save();
  assert.deepEqual(requests[1].rights, ['tags:change', 'rules:change', 'mappings:read']);
  assert.deepEqual(selects.Plugins.options, ['No access', 'Read', 'Change', 'Change + approve']);
  for (const [level, right] of [['1', 'read'], ['2', 'change'], ['3', 'approve']]) {
    selects.Plugins.value = level;
    await save();
    assert.equal(requests.pop().rights.at(-1), `plugins:${right}`);
    assert.equal(personDialog({ id: 'anna', role: 'editor', organizations: [], rights: [`plugins:${right}`] }).selects.Plugins.value, level);
  }
  selects.Role.value = 'reader';
  selects.Role.onchange();
  assert.equal(hidden(), true);
  await save();
  assert.deepEqual(requests[2].rights, []);
});

test('the first load also gets the plugin sources of an editor who may read them', async () => {
  for (const [rights, asked] of [[['plugins:read'], 1], [[], 0]]) {
    const requests = [];
    const context = vm.createContext({ SOURCES: { state: '/api/state', pluginSources: '/api/plugin-sources' }, S: { state: null, pluginSources: [] }, currentOrg: 'a',
      api: async (method, path) => { requests.push(path); return path === '/api/state' ? { orgId: 'a', rights } : [{ id: 'official' }]; }, usesFullDocumentList: () => false });
    context.may = (right) => !!context.S.state?.rights.includes(right);
    vm.runInContext(source.slice(source.indexOf('async function reload('), source.indexOf('async function switchOrg(')), context);
    await context.reload();
    await context.reload('state');
    assert.equal(requests.filter((path) => path === '/api/plugin-sources').length, asked);
    assert.equal(context.S.pluginSources.length, asked);
  }
});
