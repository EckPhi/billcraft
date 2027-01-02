const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const copy = (value) => value === undefined ? undefined : JSON.parse(JSON.stringify(value));
const settle = async () => { for (let round = 0; round < 4; round++) await new Promise(setImmediate); };
const source = fs.readFileSync('web/app.js', 'utf8');

function harness(answer = () => null) {
  const calls = [], confirms = [], opened = [];
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs: attrs || {}, value: attrs?.value ?? '', checked: !!attrs?.checked, isConnected: true, children: children.flat(Infinity),
    replaceChildren(...nodes) { this.children = nodes.flat(Infinity); }, addEventListener() {}, querySelectorAll: () => [],
    get textContent() { return this.children.join(''); }, set textContent(value) { this.children = [value]; },
  });
  const context = vm.createContext({ ...require('./roles.cjs'), ...require('./language.cjs'), STATES: {},
    h, S: { ui: {} }, sel: (value, options, attrs) => h('select', { value, ...attrs }), currentOrg: 'org', location: {}, document: { querySelectorAll: () => [] }, TYPE_LABELS: {}, fmtDate: (value) => value,
    inp: (value, attrs) => h('input', { value, ...attrs }), field: (label, input) => h('div', {}, label, input),
    queueMicrotask, toast() {}, history: { replaceState: (_state, _title, hash) => { context.location.hash = hash; } }, setTimeout: () => 0, clearTimeout() {}, fail(error) { throw error; }, goToInvoices: (filters) => opened.push(copy(filters)),
    confirmBox: (title, text, label, action) => confirms.push({ title, text, action }),
    api: async (method, path, body) => { calls.push({ method, path, body: copy(body) }); return copy(answer(method, path, body)); },
  });
  vm.runInContext(source.slice(source.indexOf('const ERP_OPERATIONS ='), source.indexOf('function backupSettings()')), context);
  const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
  const button = (tree, label) => walk(tree).find((node) => node.tag === 'button' && node.children.includes(label));
  const labelled = (tree, label) => walk(tree).find((node) => node.attrs['aria-label'] === label);
  const press = (node) => node.attrs.onclick({ currentTarget: node, target: node });
  return { context, calls, confirms, opened, text, button, labelled, press };
}

const link = (extra) => ({
  document: 'd1', exists: true, vendor: 'Acme', invoice_number: '42', record: 'R1', url: null, state: 'draft', status: 'in_sync', orphan: null, kept: false,
  changes: [], edits: [], edits_from_sent: false, overwrite: [], findings: [], message: null, problem: null, checked_at: 1, version: 'v1', attention: false,
  can_check: true, can_send: false, can_overwrite: false, can_keep: false, ...extra,
});
const overview = (extra) => ({ revision: 'r1', enabled: true, unattended: false, links: [], linked: 0, waiting: [], transfers: [], active: 0, backfill: null, ...extra });

test('every status, field and orphan reason has a label', () => {
  const app = harness();
  const rust = fs.readFileSync('src/financial/link.rs', 'utf8');
  const snake = (name) => name.replace(/(?!^)([A-Z])/g, '_$1').toLowerCase();
  const variants = (name) => [...rust.slice(rust.indexOf(`enum ${name} {`)).split('\n}')[0].matchAll(/^    ([A-Z]\w+),/gm)].map((match) => snake(match[1]));
  assert.equal(variants('Status').length, 11);
  for (const status of variants('Status')) assert.ok(app.context.erpLinkContent(link({ status }), () => {}).length, status);
  assert.equal(variants('Orphan').length, 5);
  for (const orphan of variants('Orphan')) assert.doesNotMatch(app.text(app.context.erpLinkContent(link({ orphan }), () => {})), /undefined/);
  const fields = [...rust.slice(rust.indexOf('const FIELDS')).split('];')[0].matchAll(/"(\w+)"/g)].map((match) => match[1]);
  assert.equal(fields.length, 18);
  const changes = fields.map((field) => ({ field, before: null, after: 'x' }));
  assert.doesNotMatch(app.text(app.context.erpLinkContent(link({ changes }), () => {})), /undefined/);
});

test('an edited draft shows differences and overwrites only after a confirmation', () => {
  const app = harness();
  const acts = [];
  const edited = link({ status: 'edited', can_keep: true, can_overwrite: true, attention: true,
    edits: [{ field: 'total', before: '10 EUR', after: '12 EUR' }], overwrite: [{ field: 'total', before: '12 EUR', after: '10 EUR' }] });
  const content = app.context.erpLinkContent(edited, (row, action) => acts.push(action));
  assert.match(app.text(content), /Edited in the ERP.*Total: 10 EUR → 12 EUR.*Total: 12 EUR → 10 EUR/);
  assert.equal(app.button(content, 'Send changes'), undefined);
  app.press(app.button(content, 'Overwrite'));
  assert.deepEqual(acts, []);
  app.confirms[0].action();
  app.press(app.button(content, 'Keep ERP version'));
  assert.deepEqual(acts, ['overwrite', 'keep']);
  const posted = app.context.erpLinkContent(link({ status: 'correct_in_erp', state: 'posted', changes: edited.edits }), () => {});
  assert.match(app.text(posted), /Correct in the ERP/);
  assert.equal(app.button(posted, 'Overwrite'), undefined);
});

test('the backfill selects only invoices without warnings and sends them after a confirmation', async () => {
  const row = (id, status, token, findings = []) => ({ document: id, vendor: 'Acme', invoice_number: id, date: '2026-12-01', token, message: null,
    preview: { id, vendor: 'Acme', invoice_number: id, status, findings, linked: false } });
  const backfill = { id: 'b1', start: null, sent: 0, pending: 0, rows: [
    row('1', 'ready', 't1'),
    row('2', 'warning', 't2', [{ level: 'warning', code: 'same_number', records: [{ id: 'E7', state: 'draft', url: null }] }]),
    row('3', 'excluded', null, [{ level: 'excluded', code: 'excluded_by_tag', tag: 'Private' }]),
    { ...row('4', 'ready', null), preview: null, message: 'The adapter failed.' },
  ] };
  const app = harness((method, path) => path.endsWith('/send') ? { queued: 1, changed: 0, overview: overview({ active: 1 }) } : overview({ backfill }));
  const page = app.context.erpSync();
  await settle();
  assert.match(app.text(page), /Not checked \(1\).*The adapter failed.*Ready with warnings \(1\).*Ready \(1\).*Excluded \(1\)/);
  app.press(app.button(page, 'Send 1 selected'));
  assert.equal(app.calls.length, 1);
  app.confirms[0].action();
  await settle();
  assert.deepEqual(app.calls[1], { method: 'POST', path: '/api/erp-backfill/send', body: { backfill: 'b1', tokens: ['t1'] } });
  assert.match(app.text(page), /1 queued for the ERP/);
});

test('a possible duplicate can be linked instead of sent', async () => {
  const app = harness();
  const row = { id: 'd1', vendor: 'Acme', invoice_number: '42', linked: false, findings: [{ code: 'same_number', records: [{ id: 'E7', state: 'posted' }, { id: 'E8', state: 'cancelled' }] }] };
  let done = 0;
  const buttons = app.context.erpAttachButtons(row, 'r1', () => done++);
  assert.equal(app.button(buttons, 'Link to E8'), undefined);
  app.press(app.button(buttons, 'Link to E7'));
  assert.equal(app.calls.length, 0);
  await app.confirms[0].action();
  assert.deepEqual(app.calls[0], { method: 'POST', path: '/api/erp-links', body: { revision: 'r1', document: 'd1', record: 'E7' } });
  assert.equal(done, 1);
  assert.equal(app.context.erpAttachButtons({ ...row, linked: true }, 'r1', () => {}), null);
});

test('the sync page lists decisions and acts on the version it shows', async () => {
  const links = [link({ status: 'changes_not_sent', can_send: true, attention: true }), link({ document: 'gone', exists: false, orphan: 'gone', attention: true, can_check: false })];
  const waiting = [{ document: 'w', vendor: 'Bolt', invoice_number: '7', date: '', held: false, findings: [{ level: 'blocked', code: 'awaiting_text' }], message: null }];
  const app = harness((method) => method === 'GET' ? overview({ links, waiting, linked: 2, unattended: true }) : links[0]);
  const page = app.context.erpSync();
  await settle();
  assert.match(app.text(page), /Unattended sync is on · 2 linked.*Needs a decision \(2\).*permanently deleted.*Waiting to be sent \(1\).*waiting for the PDF text/);
  app.press(app.button(page, 'Send changes'));
  await settle();
  assert.deepEqual(app.calls[1], { method: 'POST', path: '/api/erp-links/d1', body: { action: 'send', version: 'v1' } });
  app.press(app.button(page, 'Open invoice'));
  assert.equal(app.context.S.ui.selected, 'd1');
  assert.equal(app.opened[0].search, '42');
});

test('with a second ERP, each page asks about the chosen one', async () => {
  const app = harness((method, path) => path.startsWith('/api/erp-sync') ? overview({ links: [link({ document: path.endsWith('c2') ? 'd2' : 'd1', can_send: true })] }) : link());
  vm.runInContext(source.slice(source.indexOf('const openedEntry ='), source.indexOf('// ---------- invoice filters in the URL')), app.context);
  const pages = (id) => app.context.erpPage('erp-sync', app.context.erpSync, id);
  app.context.S.state = { erp: { id: 'c1', name: 'First' }, erpCopies: [] };
  assert.equal(app.labelled(pages(), 'ERP'), undefined);
  await settle();
  app.context.S.state.erpCopies = [{ id: 'c2', name: 'Second' }];
  app.calls.length = 0;
  const page = pages();
  await settle();
  const picker = app.labelled(page, 'ERP');
  picker.value = 'c2';
  picker.onchange();
  assert.equal(app.context.location.hash, '#/settings/erp-sync/c2');
  const copies = pages('c2');
  await settle();
  assert.equal(app.labelled(copies, 'ERP').value, 'c2');
  assert.deepEqual(app.calls.map((call) => call.path).filter((path) => path.startsWith('/api/erp-sync')), ['/api/erp-sync', '/api/erp-sync?connection=c2']);
  app.press(app.button(copies, 'Send changes'));
  assert.equal(app.calls.at(-1).path, '/api/erp-links/d2?connection=c2');

  // An issue about the copy opens the page of the second ERP.
  app.context.S.ui.opened = { org: 'org', section: 'erp_records', id: 'd2' };
  const opened = pages();
  await settle();
  assert.equal(app.labelled(opened, 'ERP').value, 'c2');
  // Otherwise choosing the main ERP would not change the address, and the page would stay as it is.
  assert.equal(app.context.location.hash, '#/settings/erp-sync/c2');
  assert.equal(app.context.S.ui.opened, null);
});
