const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

// The invoice list keeps its filters in the hash; this is the codec between the two.
function codec() {
  const source = fs.readFileSync('web/app.js', 'utf8');
  const start = source.indexOf('// ---------- invoice filters in the URL ----------');
  const end = source.indexOf('// ---------- invoice filters in the app ----------');
  assert.ok(start >= 0 && end > start);
  const context = vm.createContext({ ...require('./language.cjs') });
  vm.runInContext(source.slice(start, end), context);
  return context;
}

const catalog = {
  tags: [{ id: 't1' }, { id: 't2' }],
  groups: [{ id: 'g1' }],
  vendors: [{ id: 'v1' }],
  integrations: [{ id: 'i1' }],
};
const plain = { search: '', period: 'all', group: 'date', vendor: '', integration: '', tagFilter: [], tagMode: 'all', missing: '', autoAccepted: false };
// Objects from the vm context have another realm's prototypes, so compare their values.
const json = (value) => JSON.parse(JSON.stringify(value));
const nothingDropped = { tags: 0, groups: 0, vendors: 0, integrations: 0, period: 0 };

test('every filter round-trips through the hash', () => {
  const c = codec();
  const filters = { search: 'acme hosting', period: '2026-10', group: 'date', vendor: 'v1', integration: 'i1', tagFilter: ['t1', 't2'], tagMode: 'any', missing: 'group:g1', autoAccepted: true };
  const hash = c.hashFromFilters(filters);
  assert.equal(hash, '#/invoices?q=acme%20hosting&period=2026-10&vendor=v1&integration=i1&tags=t1%2Ct2&tag_mode=any&missing=g1&accepted=auto');
  assert.deepEqual(json(c.filtersFromHash(hash, catalog).filters), filters);
});

test('no filters leave a plain hash that means the same', () => {
  const c = codec();
  assert.equal(c.hashFromFilters(plain), '#/invoices');
  assert.deepEqual(json(c.filtersFromHash('#/invoices', catalog).filters), plain);
  assert.deepEqual(json(c.filtersFromHash('', catalog).filters), plain);
});

test('the tag match mode is only part of the hash when it matters', () => {
  const c = codec();
  assert.equal(c.hashFromFilters({ ...plain, tagFilter: ['t1'], tagMode: 'any' }), '#/invoices?tags=t1');
  assert.equal(c.filtersFromHash('#/invoices?tags=t1&tag_mode=any', catalog).filters.tagMode, 'any');
});

test('untagged invoices, and a missing group that wins over it', () => {
  const c = codec();
  const { filters, dropped } = c.filtersFromHash('#/invoices?untagged=1&other=2&missing=', catalog);
  assert.equal(filters.missing, 'untagged');
  assert.deepEqual(json(dropped), nothingDropped);
  assert.equal(c.droppedNote(dropped), null);
  assert.equal(c.hashFromFilters({ ...plain, missing: 'untagged' }), '#/invoices?untagged=1');
  assert.equal(c.filtersFromHash('#/invoices?missing=g1&untagged=1', catalog).filters.missing, 'group:g1');
});

test('filters that no longer exist are dropped and reported, never widened', () => {
  const c = codec();
  const { filters, dropped } = c.filtersFromHash('#/invoices?tags=t1%2Cgone%2Cgone&missing=other&vendor=gone&integration=i1&period=whenever', catalog);
  assert.deepEqual(json(filters), { ...plain, integration: 'i1', tagFilter: ['t1'] });
  assert.deepEqual(json(dropped), { tags: 1, groups: 1, vendors: 1, integrations: 0, period: 1 });
  assert.equal(c.droppedNote(dropped), 'Removed filters from this link that no longer exist: 1 tag, 1 group, 1 vendor, a period.');
});

// The same block plus the wiring that reads and writes the hash, with a fake browser around it.
const ui = { search: '', period: 'all', group: 'date', vendor: '', integration: '', tagFilter: [], tagMode: 'all', missing: '', scope: null, dropped: null, selected: null, checked: new Set(), invoiceOffset: 100 };
function app(hash, parts = ['invoices'], catalogState = {}) {
  const source = fs.readFileSync('web/app.js', 'utf8');
  const start = source.indexOf('// ---------- invoice filters in the URL ----------');
  const end = source.indexOf('function render()');
  const context = vm.createContext({ ...require('./language.cjs'),
    ...require('./roles.cjs'),
    S: { state: {}, ui: { ...ui, checked: new Set() }, tags: { tags: [{ id: 't1' }], groups: [{ id: 'g1' }] }, vendors: [{ id: 'v1' }], integrations: [{ id: 'i1' }], ...catalogState },
    location: { hash },
    history: {
      replaced: [],
      replaceState(state, title, url) { this.replaced.push(url); context.location.hash = url; },
    },
    parts: () => parts,
    rendered: 0,
    render() { context.rendered += 1; },
    renderWithSearchFocus() { context.rendered += 1; },
  });
  vm.runInContext(source.slice(start, end), context);
  return context;
}

test('a shared link restores its filters and drops the ids that are gone', () => {
  const c = app('#/invoices?q=acme&tags=t1%2Cgone&missing=g1&vendor=v1&view=date');
  c.applyHash();
  assert.equal(c.S.ui.search, 'acme');
  assert.deepEqual(json(c.S.ui.tagFilter), ['t1']);
  assert.equal(c.S.ui.missing, 'group:g1');
  assert.equal(c.S.ui.vendor, 'v1');
  assert.equal(c.S.ui.group, 'date');
  assert.equal(c.S.ui.invoiceOffset, 0);
  assert.match(c.S.ui.dropped, /1 tag/);
  // The address no longer carries the tag that does not exist.
  assert.equal(c.history.replaced.pop(), '#/invoices?q=acme&vendor=v1&tags=t1&missing=g1');
});

test('filters other pages do not touch the invoice list', () => {
  const c = app('#/settings/tags', ['settings', 'tags']);
  c.applyHash();
  assert.deepEqual(json(c.S.ui.tagFilter), []);
  assert.equal(c.S.ui.dropped, null);
  assert.deepEqual(json(c.history.replaced), []);
});

test('changing a filter writes it to the hash, and typing replaces the entry', () => {
  const c = app('#/invoices');
  c.setFilters({ missing: 'group:g1' });
  assert.equal(c.location.hash, '#/invoices?missing=g1');
  assert.equal(c.S.ui.invoiceOffset, 0);
  c.setFilters({ search: 'acme' }, { replace: true });
  assert.equal(c.location.hash, '#/invoices?q=acme&missing=g1');
  assert.deepEqual(json(c.history.replaced), ['#/invoices?q=acme&missing=g1']);
  const before = c.rendered;
  c.setFilters({ search: 'acme' }, { replace: true });
  assert.equal(c.rendered, before + 1);
});

test('opening another list replaces the filters it is not about', () => {
  const c = app('#/invoices?q=old&tags=t1&missing=g1');
  c.applyHash();
  c.goToInvoices({ search: '', vendor: 'v1', tagFilter: [], missing: '' });
  assert.equal(c.location.hash, '#/invoices?vendor=v1');
  assert.equal(c.S.ui.missing, '');
  assert.deepEqual(json(c.S.ui.tagFilter), []);
});

test('missing-group shortcuts leave the export scope, even at the same URL', () => {
  for (const hash of ['#/invoices', '#/invoices?missing=g1']) {
    const c = app(hash);
    c.applyHash();
    const source = fs.readFileSync('web/app.js', 'utf8');
    c.h = (tag, attrs, ...children) => ({ tag, attrs, children: children.flat(Infinity) });
    c.icon = () => null;
    c.S.tagCounts = { groups: [{ id: 'g1', name: 'Project', requirement: 'error', missing: 2 }] };
    vm.runInContext(source.slice(source.indexOf('function sideNavLink('), source.indexOf('function mainSidebar(')), c);
    vm.runInContext(source.slice(source.indexOf('function tagFilterState('), source.indexOf('function renderWithSearchFocus(')), c);
    c.S.ui.scope = { ids: ['export-only'], groups: [{ id: 'g1', name: 'Project' }] };
    const link = c.missingGroupLinks('invoices')[1][0];
    const before = c.rendered;
    link.attrs.onclick?.({ button: 0 });
    // Follow the anchor normally; a same-hash click does not trigger hashchange.
    if (c.location.hash !== link.attrs.href) {
      c.location.hash = link.attrs.href;
      c.applyHash();
      c.render();
    }
    assert.equal(c.S.ui.scope, null);
    assert.equal(c.invoiceQuery().missing, 'g1');
    assert.equal(c.invoiceQuery().ids, null);
    assert.ok(c.rendered > before, 'the unrestricted list must be rendered');
  }
});

test('editing filters within an export keeps its invoice restriction', () => {
  const c = app('#/invoices');
  const scope = { ids: ['export-only'], groups: [{ id: 'g1', name: 'Project' }] };
  c.S.ui.scope = scope;
  c.setFilters({ missing: 'group:g1' });
  c.applyHash();
  assert.equal(c.S.ui.scope, scope);
  assert.equal(c.S.ui.missing, 'group:g1');
});

function refreshApp(fullDocumentList) {
  const c = app('#/invoices');
  c.currentOrg = 'org';
  c.S.state = { orgId: 'org' };
  c.S.tagCounts = { groups: [{ id: 'g1', missing: 1 }] };
  c.S.pluginSources = [];
  c.may = () => false;
  c.usesFullDocumentList = () => fullDocumentList;
  c.requests = [];
  c.api = async (method, path) => {
    c.requests.push(path);
    if (path === '/api/tag-groups') return { groups: [{ id: 'g1', missing: 0 }] };
    if (path === '/api/state') return { orgId: 'org' };
    if (path === '/api/tags') return { groups: [{ id: 'g1' }], tags: [] };
    return [];
  };
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const SOURCES ='), source.indexOf('async function switchOrg(')), c);
  return c;
}

test('document refresh updates missing counts after population or rule-driven tag changes', async () => {
  for (const fullDocumentList of [false, true]) {
    // Delete/upload/accept/restore; edit invoice fields; tag changes; explicit counts.
    for (const keys of [['docs', 'state'], ['docs', 'vendors'], ['docs', 'tags'], ['docs', 'tagCounts']]) {
      const c = refreshApp(fullDocumentList);
      await c.reload(...keys);
      assert.equal(c.S.tagCounts.groups[0].missing, 0, `stale counts after ${keys}`);
      assert.equal(c.requests.filter((p) => p === '/api/tag-groups').length, 1);
      assert.equal(c.requests.includes('/api/documents'), fullDocumentList);
    }
  }
});

test('state-only polling leaves the expensive missing counts alone', async () => {
  const c = refreshApp(false);
  await c.reload('state', 'run');
  assert.deepEqual(c.requests, ['/api/state', '/api/run']);
  assert.equal(c.S.tagCounts.groups[0].missing, 1);
});


test('multiple source filters round-trip, deduplicate and drop only unknown IDs', () => {
  const c = codec();
  const sources = { ...catalog, integrations: [{ id: 'i1' }, { id: 'i2' }], vendors: [{ id: 'v1' }, { id: 'v2' }] };
  const result = c.filtersFromHash('#/invoices?integration=i1%2Ci2%2Ci1%2Cgone&vendor=v2%2Cv1', sources);
  assert.equal(result.filters.integration, 'i1,i2');
  assert.equal(result.filters.vendor, 'v2,v1');
  assert.equal(result.dropped.integrations, 1);
  assert.equal(c.hashFromFilters(result.filters), '#/invoices?vendor=v2%2Cv1&integration=i1%2Ci2');
});

test('sidebar checkboxes combine integrations and vendors and keep other filters', () => {
  const c = app('#/invoices?q=hosting&tags=t1');
  c.applyHash();
  c.S.integrations = [{id:'i1',name:'Portal',kind:'plugin'}, {id:'i2',name:'Inbox',kind:'email'}];
  c.S.vendors = [{id:'v1',name:'Hosting'}];
  c.h = (tag, attrs, ...children) => ({tag, attrs, children: children.flat(Infinity)});
  c.icon = () => null;
  c.integrationAvatar = () => null;
  c.integrationDot = () => null;
  c.tagById = (id) => c.S.tags.tags.find(t => t.id === id);
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function invoiceSourceFilters('), source.indexOf('function mainSidebar(')), c);
  vm.runInContext(source.slice(source.indexOf('function tagFilterState('), source.indexOf('function renderWithSearchFocus(')), c);
  const nodes = (tree) => tree && typeof tree === 'object' ? [tree, ...tree.children.flatMap(nodes)] : [];
  const toggle = (label, checked) => {
    const control = nodes(c.invoiceSourceFilters()).find(n => n.tag === 'input' && n.attrs['aria-label'] === label);
    assert.ok(control, label);
    control.attrs.onchange({target:{checked}});
  };
  toggle('Filter by integration Portal', true);
  toggle('Filter by integration Inbox', true);
  toggle('Filter by vendor Hosting', true);
  assert.equal(c.S.ui.integration, 'i1,i2');
  const selectedTree = nodes(c.invoiceSourceFilters());
  assert.equal(selectedTree.find(n => n.tag === 'input' && n.attrs['aria-label'] === 'Filter by integration Portal').attrs.checked, true);
  assert.equal(selectedTree.find(n => n.attrs?.['aria-label'] === 'Settings for Portal').attrs.href, '#/integration/i1');
  assert.equal(c.S.ui.vendor, 'v1');
  assert.deepEqual(json(c.invoiceQuery().integrations), ['i1','i2']);
  assert.deepEqual(json(c.invoiceQuery().vendors), ['v1']);
  assert.equal(c.S.ui.search, 'hosting');
  assert.deepEqual(json(c.S.ui.tagFilter), ['t1']);
  toggle('Filter by integration Portal', false);
  assert.equal(c.S.ui.integration, 'i2');
  toggle('Filter by integration Inbox', false);
  toggle('Filter by vendor Hosting', false);
  assert.deepEqual(json(c.invoiceQuery().integrations), []);
  assert.deepEqual(json(c.invoiceQuery().vendors), []);
  c.S.settings = { show_vendor_filters: false };
  const hidden = nodes(c.invoiceSourceFilters());
  assert.ok(!hidden.some(n => n.attrs?.['aria-label'] === 'Filter by vendor Hosting'));
  assert.ok(!hidden.some(n => n.children.includes('Vendors')));
  assert.ok(hidden.some(n => n.attrs?.['aria-label'] === 'Filter by integration Portal'));
  c.S.settings.show_vendor_filters = true;
  toggle('Filter by vendor Hosting', true);
  nodes(c.invoiceSourceFilters()).find(n => n.tag === 'button').attrs.onclick();
  assert.equal(c.S.ui.vendor, '');
  assert.equal(c.S.ui.search, 'hosting');
  assert.deepEqual(json(c.S.ui.tagFilter), ['t1']);
});


test('session view remains an explicit choice in shared links', () => {
  const c = codec();
  const hash = c.hashFromFilters({ ...plain, group: 'session' });
  assert.equal(hash, '#/invoices?view=session');
  assert.equal(c.filtersFromHash(hash, catalog).filters.group, 'session');
  assert.equal(c.filtersFromHash('#/invoices?view=date', catalog).filters.group, 'date');
});
