const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');

// Links from the BillCraft page in the ERP.
function harness(hash, docs = [], extra = {}) {
  const toasts = [], reloads = [];
  const location = { hash };
  const context = vm.createContext({ ...require('./language.cjs'),
    location, history: { replaceState: (_state, _title, target) => { location.hash = target; } }, S: { state: {}, orgs: [{ id: 'one' }, { id: 'two' }], docs, ui: {} },
    currentOrg: 'one', inboxView: { selected: null }, notAnInvoice: (doc) => !!doc.other, toast: (text) => toasts.push(text), render() {}, applyHash() {}, refreshDestinations: async () => {},
    parts: () => location.hash.replace(/^#\/?/, '').split('?')[0].split('/'), decode: decodeURIComponent, reload: async (what) => { reloads.push(what); },
    switchOrg: async (id) => { context.currentOrg = id; }, currentFilters: () => ({}), applyFilters(filters) { context.filters = filters; }, hashFromFilters: () => '#/invoices', ...extra,
  });
  vm.runInContext(source.slice(source.indexOf('let switching = null;'), source.indexOf('// ---------- invoice filters in the URL')), context);
  return { context, location, toasts };
}
const doc = (extra) => ({ id: 'd1', status: 'pending', deleted_at: null, invoice_id: 'R-1', ...extra });

test('other pages open as usual', async () => {
  assert.equal(await harness('#/inbox').context.openFromErp(), false);
});

test('an invoice opens for its review, in its own organization', async () => {
  const app = harness('#/open/two/inbox/d1', [doc({ other: true })]);
  assert.equal(await app.context.openFromErp(), true);
  assert.equal(app.context.currentOrg, 'two');
  assert.equal(app.location.hash, '#/inbox');
  const { org, selected, reviewing, others } = app.context.inboxView;
  assert.deepEqual([org, selected, reviewing, others], ['two', 'd1', true, true]);
});

test('an invoice that is no longer waiting is explained', async () => {
  const accepted = harness('#/open/one/inbox/d1', [doc({ status: 'accepted' })]);
  await accepted.context.openFromErp();
  assert.equal(accepted.location.hash, '#/invoices');
  assert.equal(accepted.context.S.ui.selected, 'd1');
  assert.equal(accepted.context.filters.search, 'R-1');
  for (const [docs, text] of [[[], /no longer in BillCraft/], [[doc({ status: 'ignored' })], /ignored or deleted/], [[doc({ status: 'accepted', deleted_at: 'x' })], /ignored or deleted/]]) {
    const app = harness('#/open/one/inbox/d1', docs);
    await app.context.openFromErp();
    assert.equal(app.location.hash, '#/inbox');
    assert.match(app.toasts[0], text);
  }
});

test('an invoice from the list of links opens without a remark', async () => {
  const accepted = harness('#/open/one/invoices/d1', [doc({ status: 'accepted' })]);
  await accepted.context.openFromErp();
  assert.deepEqual([accepted.location.hash, accepted.context.S.ui.selected, accepted.toasts], ['#/invoices', 'd1', []]);
  const pending = harness('#/open/one/invoices/d1', [doc()]);
  await pending.context.openFromErp();
  assert.deepEqual([pending.location.hash, pending.context.inboxView.selected], ['#/inbox', 'd1']);
  const gone = harness('#/open/one/invoices/d1');
  await gone.context.openFromErp();
  assert.equal(gone.location.hash, '#/invoices');
  assert.match(gone.toasts[0], /no longer in BillCraft/);
});

test('an unknown organization changes nothing', async () => {
  const app = harness('#/open/three/inbox/d1');
  await app.context.openFromErp();
  assert.equal(app.context.currentOrg, 'one');
  assert.match(app.toasts[0], /not in this BillCraft/);
});

test('an entry of a list is shown once, and only in its own list', async () => {
  const app = harness('#/open/one/issues/overdue%3Ad1');
  await app.context.openFromErp();
  assert.equal(app.location.hash, '#/attention');
  const shown = [];
  const row = { dataset: { entry: 'overdue:d1' }, classList: { add: (name) => shown.push(name) }, scrollIntoView() {}, focus() {} };
  const list = (rows) => ({ querySelectorAll: () => rows });
  app.context.showOpened('erp_records', list([]), 'gone');
  assert.deepEqual(app.toasts, []);
  app.context.showOpened('issues', list([row]), 'gone');
  app.context.showOpened('issues', list([]), 'gone');
  assert.deepEqual([shown, app.toasts], [['opened'], []]);

  const solved = harness('#/open/one/erp_records/d1');
  await solved.context.openFromErp();
  assert.equal(solved.location.hash, '#/settings/erp-sync');
  solved.context.showOpened('erp_records', list([]), 'gone');
  assert.deepEqual(solved.toasts, ['gone']);
});

test('somebody who went elsewhere meanwhile stays there', async () => {
  const app = harness('#/open/one/inbox/d1', [doc()]);
  app.context.reload = async () => { app.location.hash = '#/vendors'; };
  assert.equal(await app.context.openFromErp(), true);
  assert.equal(app.location.hash, '#/vendors');
});

test('nothing is shown while the other organization still loads', async () => {
  let loaded;
  const app = harness('#/open/two/inbox/d1', [doc()], { switchOrg: (id) => { app.context.currentOrg = id; return new Promise((done) => { loaded = done; }); } });
  const link = app.context.openFromErp();
  app.location.hash = '#/vendors';
  let shown = false;
  const page = app.context.openFromErp().then((handled) => { shown = true; return handled; });
  const second = (app.location.hash = '#/open/two/issues', app.context.openFromErp());
  await new Promise(setImmediate);
  assert.equal(shown, false);
  assert.equal(app.location.hash, '#/open/two/issues');
  loaded();
  assert.deepEqual(await Promise.all([link, page, second]), [true, false, true]);
  assert.equal(app.location.hash, '#/attention');
});
