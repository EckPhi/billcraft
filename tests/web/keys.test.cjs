const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');

/** The dialog for a key, as the person with this role sees it. */
function dialog(role, key, rights = []) {
  const requests = [], roles = ['reader', 'editor', 'admin'];
  const selects = {};
  let save;
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { orgs: [{ id: 'org', name: 'House' }], settings: {} }, currentOrg: 'org',
    can: (needed) => roles.indexOf(role) >= roles.indexOf(needed),
    may: (right) => role === 'admin' || rights.includes(right),
    h: () => ({}), rowItem: () => ({}), field: () => ({}), icon: () => null,
    inp: (value) => ({ value, focus() {} }),
    sel: (value, options, attrs) => selects[attrs['aria-label']] = { value, options: [...options].map(([, label]) => label) },
    modal: (title, body, actions) => { save = actions[0].onclick; },
    adminRequest: async (method, path, body) => requests.push(JSON.parse(JSON.stringify({ method, path, body }))),
  });
  vm.runInContext(source.slice(source.indexOf('const KEY_PERMISSIONS'), source.indexOf('function noAccessPage()')), context);
  context.keyDialog(key, async () => {});
  return { selects, requests, save };
}

const key = (scopes) => ({ id: 'key', label: 'Robot', org_id: 'org', scopes });

test('a person only chooses what their role permits', () => {
  const offered = (role) => dialog(role, key([])).selects;
  assert.deepEqual(Object.keys(offered('reader')), ['Organization', 'Invoices and vendors', 'Payment data', 'Tagging rules']);
  assert.deepEqual(offered('reader')['Invoices and vendors'].options, ['No access', 'Read']);
  assert.deepEqual(offered('editor')['Invoices and vendors'].options, ['No access', 'Read', 'Change']);
  assert.equal(offered('editor').Tags, undefined);
  assert.deepEqual(offered('editor')['Tagging rules'].options, ['No access', 'Read']);
  const advanced = dialog('editor', key([]), ['tags:change']).selects;
  assert.deepEqual(advanced.Tags.options, ['No access', 'Change']);
  assert.deepEqual(advanced['Tagging rules'].options, ['No access', 'Read']);
  assert.equal(advanced['Notices from the ERP'], undefined);
  assert.deepEqual(offered('admin')['Tagging rules'].options, ['No access', 'Read', 'Change']);
  const mapper = dialog('editor', key([]), ['mappings:read']).selects;
  assert.deepEqual(mapper['ERP mappings and sync'].options, ['No access', 'Read']);
  assert.equal(mapper['Server settings'], undefined);
  assert.deepEqual(offered('admin')['Server settings'].options, ['No access', 'Read']);
});

test('the dialog shows the permissions of a key and saves them again', async () => {
  const scopes = ['read', 'edit', 'finance', 'rules:read'];
  const { selects, requests, save } = dialog('admin', key(scopes));
  const shown = Object.entries(selects).filter(([, select]) => select.value !== '0').map(([label, select]) => [label, select.value]);
  assert.deepEqual(shown, [['Organization', 'org'], ['Invoices and vendors', '2'], ['Payment data', '1'], ['Tagging rules', '1']]);
  await save();
  assert.deepEqual(requests[0], { method: 'PUT', path: '/api/account/keys/key', body: { label: 'Robot', org_id: 'org', scopes } });
});

test('a key of an organization that is gone never widens by itself', async () => {
  const { selects, requests, save } = dialog('admin', { ...key(['rules:change']), org_id: 'gone' });
  assert.equal(selects.Organization.value, '');
  assert.equal(selects['Tagging rules'].value, '2');
  await assert.rejects(save, /Choose an organization/);
  selects.Organization.value = 'org';
  await save();
  assert.deepEqual(requests[0].body, { label: 'Robot', org_id: 'org', scopes: ['rules:change'] });
});

test('sending to the ERP includes reading, and a key needs a permission', async () => {
  const { selects, requests, save } = dialog('editor', key([]));
  await assert.rejects(save, /at least one permission/);
  selects['ERP transfers'].value = '1';
  selects.Organization.value = '*';
  await save();
  assert.deepEqual(requests[0].body, { label: 'Robot', org_id: null, scopes: ['read', 'erp'] });
});
