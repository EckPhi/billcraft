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
