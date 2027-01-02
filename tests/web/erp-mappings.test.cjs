const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const copy = (value) => value === undefined ? undefined : JSON.parse(JSON.stringify(value));
const settle = () => new Promise(setImmediate);

function harness(answer) {
  const calls = [], modals = [], toasts = [];
  const h = (tag, attrs = {}, ...children) => ({
    tag, attrs: attrs || {}, value: attrs?.value ?? '', checked: !!attrs?.checked, isConnected: true, children: children.flat(Infinity),
    replaceChildren(...nodes) { this.children = nodes.flat(Infinity); },
    get textContent() { return this.children.join(''); }, set textContent(value) { this.children = [value]; },
  });
  const context = vm.createContext({ ...require('./language.cjs'), ...require('./roles.cjs'),
    h, S: { state: {} }, currentOrg: 'org', location: {}, document: { querySelectorAll: () => [] }, TYPE_LABELS: { refund: 'Refund' }, fmtDate: (value) => value,
    inp: (value, attrs) => h('input', { value, ...attrs }), field: (label, input) => h('div', {}, label, input),
    toast: (message) => toasts.push(message),
    modal: (title, body) => { const entry = { title, tree: h('div', {}, body), closed: false }; modals.push(entry); return () => { entry.closed = true; }; },
    api: async (method, path, body) => { calls.push({ method, path, body: copy(body) }); return copy(answer(method, path, body)); },
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const ERP_OPERATIONS ='), source.indexOf('function backupSettings()')), context);
  const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
  const labelled = (tree, label) => walk(tree).find((node) => node.attrs['aria-label'] === label);
  const button = (tree, label) => walk(tree).find((node) => node.tag === 'button' && node.children.includes(label));
  const press = (node) => node.attrs.onclick({ currentTarget: node, target: node });
  return { context, calls, modals, toasts, text, labelled, button, press };
}

const tag = (id, extra = {}) => ({ id, name: `Tag ${id}`, group: null, requirement: 'optional', excluded: false, target: null, regrouped: false, ...extra });
const listing = { revision: 'r1', company: 'Example', vendors: [{ id: 'v1', name: 'Acme', target: null }], tags: [tag('t1'), tag('t2', { group: 'House', requirement: 'error' })] };
const records = [{ id: 'A', label: 'House', detail: '100', url: null }, { id: 'B', label: 'House', detail: '200', url: null }];

test('ambiguous tags are listed apart and only a person chooses a record', async () => {
  const mapped = { ...listing, tags: [listing.tags[0], { ...listing.tags[1], target: records[1] }] };
  const sync = { unattended: false, links: [{ can_send: true, changes: [{ field: 'tags' }] }, { can_send: true, changes: [{ field: 'total' }] }] };
  const app = harness((method, path) => path === '/api/erp-sync' ? sync : path.endsWith('/check') ? { vendors: {}, tags: { t1: { status: 'unmapped' }, t2: { status: 'ambiguous', records } } } : method === 'PUT' ? mapped : listing);
  const page = app.context.erpMappings();
  await settle(); await settle();
  assert.match(app.text(page), /Several ERP records match \(1\).*Tag t2.*Not mapped \(1\).*Tag t1/);
  assert.equal(app.calls.filter((call) => call.method === 'PUT').length, 0);
  app.press(app.labelled(page, 'Choose the ERP record for Tag t2'));
  const dialog = app.modals[0];
  assert.match(app.text(dialog.tree), /100 · A.*200 · B/);
  await app.press(walk(dialog.tree).filter((node) => node.children.includes('Choose'))[1]);
  assert.deepEqual(app.calls.find((call) => call.method === 'PUT'), { method: 'PUT', path: '/api/erp-mappings', body: { revision: 'r1', subject: 'tag', id: 't2', target: 'B' } });
  assert.equal(dialog.closed, true);
  assert.match(app.text(page), /Mapped \(1\)/);
  await settle();
  assert.match(app.text(page), /1 draft was sent with other tags\. .*Review and update/);
});

test('exclusions work without a connection', async () => {
  const app = harness(() => ({ ...listing, revision: null, company: null }));
  const page = app.context.erpMappings();
  await settle();
  assert.match(app.text(page), /has no ERP connection/);
  assert.equal(app.button(page, 'Choose'), undefined);
  const box = app.labelled(page, 'Exclude invoices tagged Tag t1');
  box.checked = true;
  await box.attrs.onchange({ target: box });
  assert.deepEqual(app.calls.map((call) => call.path), ['/api/erp-mappings', '/api/erp-mappings/exclusion']);
  assert.deepEqual(app.calls[1].body, { tag: 't1', excluded: true });
});

test('the preview groups invoices, names reasons and stops at a failure', async () => {
  const row = (id, status, findings) => ({ id, vendor: 'Acme', invoice_number: id, date: '2026-12-01', status, findings });
  const invoices = [
    row('1', 'ready', [{ level: 'ready', code: 'tag', tag: 'Hosting', group: null, resolution: { status: 'unmapped' } }]),
    row('2', 'blocked', [{ level: 'blocked', code: 'tag', tag: 'A', group: 'House', resolution: { status: 'ambiguous', records } }, { level: 'blocked', code: 'unsupported_type', document_type: 'refund' }]),
    row('3', 'excluded', [{ level: 'excluded', code: 'excluded_by_tag', tag: 'Private' }]),
  ];
  let previews = 0;
  const app = harness((method, path) => {
    if (path === '/api/erp-mappings') return listing;
    if (previews++) throw Object.assign(new Error('failed'), { data: { outcome: 'erp_error', http_status: 503 } });
    return { invoices };
  });
  await app.context.erpPreview(Array.from({ length: 12 }, (_, index) => String(index)));
  const shown = app.text(app.modals[0].tree);
  assert.match(shown, /Blocked \(1\).*Ready \(1\).*Excluded \(1\)/);
  assert.match(shown, /2 ERP records match\. Choose one \(House · A, House · B\)/);
  assert.match(shown, /Tag Hosting: Not mapped to an ERP record\. The invoice is sent without this tag\./);
  assert.match(shown, /Refund is not supported/);
  assert.match(shown, /The preview stopped: The ERP was reached but reported an error\. Check its logs\. \(HTTP 503\) 9 invoices were not checked/);
  assert.deepEqual(app.calls.slice(1).map((call) => call.body.ids.length), [10, 2]);
});

test('every reason has its own text', () => {
  const rust = fs.readFileSync('src/financial/preview.rs', 'utf8');
  const reasons = rust.slice(rust.indexOf('enum Reason {'), rust.indexOf('struct Existing'));
  const codes = [...reasons.matchAll(/^    ([A-Z]\w+)/gm)].map(([, name]) => name.replace(/(?!^)([A-Z])/g, '_$1').toLowerCase());
  assert.ok(codes.length > 15);
  const app = harness(() => null);
  for (const code of codes) {
    const text = app.context.erpFinding({ code, level: 'warning', resolution: { status: 'unmapped' }, records: [], values: [], parts: [], tag: 'T', group: 'G' });
    assert.notEqual(text, code);
  }
});

test('sending requires confirmation and only submits selected transfer tokens', async () => {
  const row = (id, status, token, findings = []) => ({
    id, vendor: 'Acme', invoice_number: id, date: '2026-12-01', status, transfer_token: token, findings,
  });
  const app = harness((method, path) => {
    if (path === '/api/erp-mappings') return listing;
    if (path === '/api/erp-transfers') return [{ id: 'queued' }];
    return { invoices: [
      row('001', 'ready', 'ready-token'),
      row('002', 'warning', 'warning-token', [{ level: 'warning', code: 'missing_group', group: 'Department' }]),
      row('003', 'excluded'),
      row('004', 'blocked'),
    ] };
  });
  await app.context.erpPreview(['001', '002', '003', '004']);
  const dialog = app.modals[0].tree;
  assert.equal(app.calls.filter((call) => call.path === '/api/erp-transfers').length, 0);
  assert.match(app.text(dialog), /A tag from Department is missing/);
  assert.equal(app.labelled(dialog, 'Send Acme 003 to ERP'), undefined);
  assert.equal(app.labelled(dialog, 'Send Acme 004 to ERP'), undefined);
  const omit = app.labelled(dialog, 'Send Acme 001 to ERP');
  omit.checked = false;
  omit.attrs.onchange({ target: omit });
  await app.press(app.button(dialog, 'Send drafts to ERP'));
  assert.deepEqual(app.calls.at(-1), { method: 'POST', path: '/api/erp-transfers', body: { tokens: ['warning-token'] } });
  assert.match(app.text(dialog), /1 invoice queued for the ERP/);
});

test('invoice status shows the ERP link and retries only the displayed transfer', async () => {
  const app = harness(() => null);
  const actions = [];
  const transfer = { id: 'transfer-one', phase: 'original', can_retry: true, url: 'https://erp.example.com/drafts/1', error: 'ERP is temporarily unavailable' };
  const contents = app.context.erpTransferContent(transfer, (...args) => actions.push(args));
  assert.match(app.text(contents), /Sending original PDF.*Open in ERP.*temporarily unavailable/);
  assert.equal(walk(contents).find((node) => node.tag === 'a').attrs.href, transfer.url);
  await app.press(app.button(contents, 'Retry'));
  assert.deepEqual(actions, [[transfer, 'retry']]);
  const review = app.context.erpTransferContent({ ...transfer, phase: 'review_draft', can_retry: false, can_confirm_absent: true }, () => {});
  assert.match(app.text(review), /Needs review.*Resolve draft status/);
  assert.equal(app.button(review, 'Retry'), undefined);
});
