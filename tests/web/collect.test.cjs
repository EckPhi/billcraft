const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const first = { id: 'a', name: 'First', collectors: [{ id: 'a1', name: 'Mail', needs_sign_in: false }] };
const second = { id: 'b', name: 'Second', collectors: [{ id: 'b1', name: 'Shop', needs_sign_in: true }] };
const item = (id, name, extra) => ({ integration_id: id, org_name: id[0] === 'a' ? 'First' : 'Second', name, status: 'done', reason: '', found: 1, new: 1, log: [], ...extra });
const run = (id, org_id, items) => ({ id, org_id, started_at: '2027-01-01T12:00:00Z', mode: 'smart', trigger: 'schedule', new_documents: items.length, items });
const shared = run('shared', '', [item('a1', 'Mail'), item('b1', 'Shop', { status: 'skipped', reason: 'Needs sign-in', new: 0 })]);

function text(node) {
  if (node == null || typeof node === 'boolean') return '';
  return Array.isArray(node) ? node.map(text).join('') : node.children ? text(node.children) : String(node);
}
function find(node, match, found = []) {
  if (Array.isArray(node)) node.forEach((child) => find(child, match, found));
  else if (node?.children) { if (match(node)) found.push(node); find(node.children, match, found); }
  return found;
}
const button = (page, label) => find(page, (el) => el.tag === 'button' && text(el) === label)[0];
const settle = () => new Promise((resolve) => setImmediate(resolve));

async function harness({ latest = shared, running = false, history = [shared], role = 'admin' } = {}) {
  const calls = [];
  const root = { children: [], replaceChildren(...children) { this.children = children; } };
  const context = vm.createContext({ ...require('./language.cjs'),
    document: { activeElement: null, documentElement: { dataset: {} }, querySelector: (selector) => selector === '#root' ? root : null, querySelectorAll: () => [] },
    window: { addEventListener() {} }, console, location: { hash: '#/collect' }, FormData: class {},
    localStorage: { getItem: () => 'a', setItem() {}, removeItem() {} }, instancePath: (path) => path,
    setTimeout: () => 1, clearTimeout() {},
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(0, source.lastIndexOf('start();')), context);
  context.h = (tag, attrs, ...children) => ({ tag, attrs: attrs || {}, children, append(...more) { this.children.push(...more); } });
  context.mainShell = (content) => content;
  context.toast = () => {};
  const S = vm.runInContext('S', context);
  Object.assign(S, { orgs: [first, second], integrations: [{ id: 'a1' }], state: { role, organization: 'First', orgId: 'a', running }, run: { run: latest, running, live: [] } });
  const app = {};
  const server = { history, fails: false };
  context.api = async (method, path, body) => {
    calls.push([method, path, body && JSON.parse(JSON.stringify(body))]);
    if (server.fails) throw new Error('offline');
    return path === '/api/runs' ? server.history : {};
  };
  context.reload = async (...what) => { calls.push(['reload', ...what]); app.onReload?.(what); };
  context.switchOrg = async (id) => { calls.push(['switch', id]); S.state.organization = 'Second'; };
  context.render();
  await settle();
  return Object.assign(app, { context, S, calls, server, page: () => root.children[0], loads: () => calls.filter(([, path]) => path === '/api/runs').length });
}

test('Collect shows only the selected organization, or all of them', async () => {
  const app = await harness();
  const names = () => find(app.page(), (el) => el.attrs.class === 'run-item').map(text).join('|');
  assert.match(names(), /Mail/);
  assert.doesNotMatch(names(), /Shop|First/);
  assert.match(text(app.page()), /1 new invoice collected/);
  button(app.page(), 'All organizations').attrs.onclick();
  assert.match(names(), /MailFirst.*ShopSecond/);
});

test('a manual run of another organization does not hide the last own run', async () => {
  const other = run('other', 'b', [item('b1', 'Shop')]);
  const app = await harness({ latest: other, running: true, history: [shared] });
  const shown = text(app.page());
  assert.match(shown, /BillCraft is collecting for Second\. You can start here when it is done\./);
  assert.match(shown, /1 of 1 done/);
  assert.equal(button(app.page(), 'Stop all'), undefined);
  assert.equal(button(app.page(), 'Run all'), undefined);
});

test('a sign-in for another organization shows a notice that starts it there', async () => {
  const app = await harness();
  assert.match(text(app.page()), /Second: Shop needs you to sign in\./);
  await button(app.page(), 'Sign in').attrs.onclick();
  const post = app.calls.findIndex(([method]) => method === 'POST');
  assert.deepEqual(app.calls[post], ['POST', '/api/run', { mode: 'force', only: ['b1'] }]);
  assert.deepEqual(app.calls[post - 1], ['switch', 'b']);
});

test('a run that ended between two looks also refreshes the sign-in notice', async () => {
  const app = await harness({ latest: run('old', 'a', [item('a1', 'Mail')]) });
  app.onReload = (what) => { if (what.includes('run')) app.S.run = { run: shared, running: false, live: [] }; };
  app.calls.length = 0;
  await app.context.poll();
  assert.ok(app.calls.some(([name, ...what]) => name === 'reload' && what.includes('orgs')));
});

test('the notice stays with all organizations unless the page lists the integration', async () => {
  const notice = /Second: Shop needs you to sign in/;
  const own = await harness({ latest: run('own', 'a', [item('a1', 'Mail')]) });
  button(own.page(), 'All organizations').attrs.onclick();
  assert.match(text(own.page()), notice);
  const listed = await harness();
  button(listed.page(), 'All organizations').attrs.onclick();
  assert.doesNotMatch(text(listed.page()), notice);
});

test('the notice ends once the integration of a running run is signed in', async () => {
  const show = async (status) => text((await harness({ latest: run('now', 'b', [item('b1', 'Shop', { status })]), running: true })).page());
  assert.match(await show('sign_in'), /needs you to sign in/);
  assert.doesNotMatch(await show('collecting'), /needs you to sign in/);
});

test('an automatic run that only goes on for others counts as done here', async () => {
  const latest = run('now', '', [item('a1', 'Mail', { status: 'skipped', reason: 'Up to date', new: 0 }), item('b1', 'Shop', { status: 'collecting' })]);
  const app = await harness({ latest, running: true });
  const shown = text(app.page());
  assert.match(shown, /BillCraft is collecting for another organization/);
  assert.match(shown, /You are up to date/);
  assert.equal(button(app.page(), 'Stop all'), undefined);
  button(app.page(), 'All organizations').attrs.onclick();
  assert.ok(button(app.page(), 'Stop all'));
});

test('people who are not administrators get no switch and no notice', async () => {
  const app = await harness({ role: 'editor' });
  assert.equal(button(app.page(), 'All organizations'), undefined);
  assert.doesNotMatch(text(app.page()), /Second/);
});

test('polling draws Collect again only when something changed', async () => {
  const app = await harness();
  const before = app.page();
  await app.context.poll();
  assert.equal(app.page(), before);
  assert.equal(app.loads(), 1);
  app.S.run = { run: run('next', 'a', [item('a1', 'Mail', { new: 4 })]), running: false, live: [] };
  await app.context.poll();
  await settle();
  assert.notEqual(app.page(), before);
  assert.match(text(app.page()), /4 new invoices collected/);
  assert.equal(app.loads(), 2);
});

test('earlier runs that could not be loaded are loaded again', async () => {
  const app = await harness();
  app.server.fails = true;
  app.S.run = { run: run('next', 'a', [item('a1', 'Mail')]), running: false, live: [] };
  await app.context.poll();
  await settle();
  const loads = app.loads();
  app.server.fails = false;
  await app.context.poll();
  await settle();
  assert.equal(app.loads(), loads + 1);
  await app.context.poll();
  assert.equal(app.loads(), loads + 1);
});

test('a redrawn page returns to its place once the rest of it has loaded', () => {
  const source = fs.readFileSync('web/app.js', 'utf8');
  const start = source.indexOf('function keepScrollTop(');
  let grow;
  const listeners = new Map();
  const context = vm.createContext({ ...require('./language.cjs'), setTimeout: () => 1, clearTimeout() {}, MutationObserver: class { constructor(callback) { grow = callback; } observe() {} disconnect() { grow = null; } } });
  vm.runInContext(source.slice(start, source.indexOf('\n}\n', start) + 3), context);
  const page = () => { let top = 0; return { max: 100, get scrollTop() { return top; }, set scrollTop(value) { top = Math.min(value, this.max); }, addEventListener: (type, run) => listeners.set(type, run), removeEventListener() {} }; };
  const loading = page();
  context.keepScrollTop(loading, 640);
  assert.equal(loading.scrollTop, 100);
  loading.max = 900;
  grow();
  assert.equal(loading.scrollTop, 640);
  assert.equal(grow, null);
  const used = page();
  context.keepScrollTop(used, 640);
  listeners.get('wheel')();
  assert.equal(grow, null, 'a person who scrolls decides the place');
  assert.equal(used.keptTop, undefined);
});
