const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function harness(report) {
  const calls = [], dialogs = [], toasts = [];
  const context = vm.createContext({ ...require('./language.cjs'), ...require('./roles.cjs'),
    S: { destinations: [{id:'folder',enabled:true}], ui:{} },
    api: async (method, url, body) => { calls.push({url,body}); return url.endsWith('export-validation') ? report : {...report, validation_required:false, queued:true}; },
    modal: (title, body, actions) => dialogs.push({title,body,actions}),
    h: (...args) => args, field: (...args) => args, sel: () => ({value:'folder'}),
    toast: (...args) => toasts.push(args), setTimeout: () => {}, reload: async () => {}, render: () => {}, fmtDate: x => x,
  });
  const source = fs.readFileSync('web/app.js','utf8');
  vm.runInContext(source.slice(source.indexOf('const EXPORT_FAILURES'), source.indexOf('// ---------- tags ----------')),context);
  vm.runInContext(source.slice(source.indexOf('const pluginSearchPath ='), source.indexOf('function pluginMissing(')), context);
  return {context,calls,dialogs,toasts};
}
const entry = (id,group) => ({id,groups:[group],group_ids:[group]});

test('mixed batch waits for explicit eligible export and carries confirmation', async () => {
  const report = {blocked:[entry('b','Cost center')],warnings:[entry('w','Project')],eligible_ids:['w','ok'],validation_required:true,validation_token:'current'};
  const {context,calls,dialogs} = harness(report);
  await context.runInvoiceExport({ids:['b','w','ok'],destination_id:'folder'});
  assert.deepEqual(calls.map(x=>x.url), ['/api/documents/export-validation']);
  const action = dialogs[0].actions.find(x=>x.label==='Export eligible invoices');
  assert.ok(action);
  await action.onclick();
  assert.equal(calls[1].url,'/api/documents/export');
  assert.equal(calls[1].body.confirmation,'current');
});

test('warning-only offers proceed; all-blocked offers correction only', async () => {
  for (const blocked of [[],[entry('b','Cost center')]]) {
    const {context,calls,dialogs} = harness({blocked,warnings:[entry('w','Project')],eligible_ids:blocked.length?[]:['w'],validation_required:true,validation_token:'t'});
    let scope;
    context.showExportScope = entries => { scope=entries; };
    await context.runInvoiceExport({ids:['w']});
    assert.equal(dialogs[0].actions.some(x=>x.label==='Export with warnings'), !blocked.length);
    await dialogs[0].actions.find(x=>x.label==='Open these invoices').onclick();
    assert.equal(calls.length,1);
    assert.ok(scope.some(x=>x.id==='w'));
  }
});

test('export settings offer a catalog link until an exporter is installed', () => {
  const h = (tag, attrs, ...children) => ({
    tag, attrs, children: children.flat(Infinity),
    append(...nodes) { this.children.push(...nodes.flat(Infinity)); },
  });
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { plugins: [], destinations: [], docs: [] },
    h, icon: () => null, rowItem: (...children) => h('div', {}, ...children),
    isExporter: (plugin) => plugin.kind === 'exporter',
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function exporterDefinitions('),
    source.indexOf('// ---------- integrations ----------')), context);
  vm.runInContext(source.slice(source.indexOf('const pluginSearchPath ='), source.indexOf('function pluginMissing(')), context);
  const nodes = (node) => node && typeof node === 'object'
    ? [node, ...node.children.flatMap(nodes)] : [];
  const first = nodes(context.exportSettings());
  assert.ok(first.some((node) => node.attrs.href === '#/settings/plugins/exporter'));
  assert.ok(first.every((node) => !node.children.includes('Add destination')));

  context.S.destinations.push({ id: 'legacy', exporter_id: 'billcraft-webhook', name: 'Saved webhook' });
  context.S.plugins.push({ kind: 'exporter', definition: { id: 'billcraft-folder', name: 'Folder' } });
  // A package that conflicts with an included exporter does not run, so it adds no destinations.
  context.S.plugins.push({ kind: 'exporter', conflict: 'Reserved', replaced: true, definition: { id: 'billcraft-webhook', name: 'Copy' } });
  const partial = nodes(context.exportSettings());
  assert.ok(partial.some((node) => node.attrs.href === '#/settings/plugins/exporter/billcraft-webhook'));
  assert.ok(partial.some((node) => node.children.includes('Saved webhook')));
  assert.equal(partial.filter((node) => node.children.includes('Add destination')).length, 1);
});

test('the sidebar lists destinations with their state', () => {
  const h = (tag, attrs, ...children) => ({ tag, attrs, children: children.flat(Infinity) });
  const opened = [];
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { plugins: [{ kind: 'exporter', definition: { id: 'folder', name: 'Folder' } }], destinations: [
      { id: '1', exporter_id: 'folder', name: 'Archive', enabled: true, failed_exports: 0 },
      { id: '2', exporter_id: 'folder', name: 'Broken', enabled: true, failed_exports: 2 },
      { id: '3', exporter_id: 'folder', name: '', enabled: false, failed_exports: 0 },
      { id: '4', exporter_id: 'gone', name: 'Old', enabled: true, failed_exports: 0, exporter_error: 'Install it' },
      { id: '5', exporter_id: 'folder', name: 'Changed', enabled: true, failed_exports: 1, exporter_error: 'Review and save the destination settings' },
    ] },
    h, icon: () => null, isExporter: (plugin) => plugin.kind === 'exporter', editDestination: (d) => opened.push(d.id),
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function destinationNav('), source.indexOf('function newDestination(')), context);
  vm.runInContext(source.slice(source.indexOf('function exporterDefinitions('), source.indexOf('function exportSettings(')), context);
  const [head, ...links] = context.destinationNav().children;
  assert.equal(head.children[0].children[0], 'Your Destinations (5)');
  assert.deepEqual(links.map((link) => link.attrs.title), ['Archive: On', 'Broken: 2 failed exports', 'Folder: Off', 'Old: Exporter not installed', 'Changed: Review and save the destination settings']);
  let prevented = 0;
  for (const link of links) link.attrs.onclick({ preventDefault: () => { prevented += 1; } });
  assert.deepEqual(opened, ['1', '2', '3', '5']);
  assert.equal(prevented, 4);
});

test('the sidebar shows an export that fails later without redrawing the page', async () => {
  let failed = 0, replaced = 0, redrawn = 0;
  const section = () => ({ outerHTML: `failed ${failed}`, querySelectorAll: () => [], replaceWith(next) { replaced += 1; shown = next; } });
  let shown = section();
  const context = vm.createContext({ ...require('./language.cjs'),
    S: { state: { running: false } }, loginVisible: false, pollTimer: null, clearTimeout: () => {}, setTimeout: () => {}, window: {},
    parts: () => ['settings', 'plugin'], reload: async () => {}, destinationNav: section, render: () => { redrawn += 1; },
    document: { querySelectorAll: () => [], activeElement: null }, $: (selector) => selector === '.side-destinations' ? shown : null,
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('async function refreshDestinations('), source.indexOf('// Required tag groups come with a shortcut')), context);
  vm.runInContext(source.slice(source.indexOf('async function poll('), source.indexOf('async function start(')), context);
  await context.poll();
  assert.equal(replaced, 0);
  failed = 1;
  await context.poll();
  assert.equal(replaced, 1);
  assert.equal(shown.outerHTML, 'failed 1');
  assert.equal(redrawn, 0);
});

test('a possible duplicate needs a choice between sending again and the other invoices', async () => {
  const partial = [{id:'p',vendor:'Acme',invoice_id:'INV-42',destination_id:'folder',references:['voucher-42','voucher-43']}];
  const report = {blocked:[],warnings:[],partial,eligible_ids:['p','ok'],eligible_without_partial:['ok'],validation_required:true,validation_token:'current'};
  const {context,calls,dialogs} = harness(report);
  await context.runInvoiceExport({ids:['p','ok'],destination_id:'folder'});
  assert.equal(calls.length, 1);
  assert.match(JSON.stringify(dialogs[0].body), /second record.*Acme.*INV-42.*existing records voucher-42, voucher-43/);
  const action = label => dialogs[0].actions.find(x => x.label === label);
  assert.ok(!action('Export with warnings'));
  await action('Export the others').onclick();
  assert.equal(calls[1].body.skip_partial, true);
  assert.equal(calls[1].body.confirmation, undefined);
  await action('Send again anyway').onclick();
  const sent = calls.at(-1);
  assert.equal(sent.url, '/api/documents/export');
  assert.equal(sent.body.confirmation, 'current');
  assert.ok(!sent.body.skip_partial);

  const only = harness({...report, eligible_ids:['p'], eligible_without_partial:[]});
  await only.context.runInvoiceExport({ids:['p']});
  assert.ok(!only.dialogs[0].actions.some(x => x.label === 'Export the others'));
});

test('failed exports offer the next step that fits the failure', () => {
  const {context} = harness({});
  let edited;
  context.editDestination = dest => { edited = dest.id; };
  context.exporterDefinitions = () => new Map([
    ['billcraft-email', {hostCapability:{kind:'mail'}}], ['billcraft-lexware', {hostCapability:{kind:'http'}}],
  ]);
  const step = (exporter_id, code, extra) => context.exportNextStep({id:'dest',exporter_id}, {status:'failed',code,...extra});
  const text = (...args) => JSON.stringify(step(...args));
  const find = (node, tag) => Array.isArray(node) ? (node[0] === tag ? node : node.map(x => find(x, tag)).find(Boolean)) : null;

  find(step('billcraft-lexware','authentication_failed'), 'button')[1].onclick();
  assert.equal(edited, 'dest');
  assert.match(text('billcraft-email','authentication_failed'), /#\/settings\/server/);
  assert.ok(!text('billcraft-email','authentication_failed').includes('Open destination settings'));
  assert.match(text('billcraft-email','invalid_configuration'), /Open destination settings.*Open mail server settings/);
  assert.match(text('billcraft-sevdesk','invalid_configuration'), /plugins\/exporter\/billcraft-sevdesk/);
  assert.match(text('billcraft-lexware','partial_delivery',{existing:['voucher-42']}), /Check the recipient.*voucher-42/);
  // A later failure keeps its own next step next to the records that exist.
  const later = {existing:['voucher-42','voucher-43']};
  assert.match(text('billcraft-lexware','authentication_failed',later), /Sign-in failed.*Check the recipient.*voucher-42, voucher-43.*Open destination settings/);
  assert.match(text('billcraft-lexware',undefined,later), /Check the recipient.*voucher-42, voucher-43/);
  assert.match(text('billcraft-lexware','rate_limited'), /Wait/);
  // A removed destination has no settings to open, and older history has no code.
  assert.ok(!find(context.exportNextStep(undefined, {status:'failed',code:'authentication_failed'}), 'button'));
  assert.equal(step('billcraft-lexware', undefined), null);
  assert.equal(step('billcraft-lexware', 'from_the_future'), null);
});

test('a booking month shows every exclusion and exports exactly the preview', async () => {
  const h = (tag, attrs, ...children) => ({ tag, attrs, children: children.flat(Infinity).filter((x) => x != null && x !== false) });
  const context = vm.createContext({ ...require('./language.cjs'), h, fmtDate: (x) => x, fmtTime: (x) => x });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const exactMoney'), source.indexOf('// Organization and custom folder patterns')), context);
  const money = (amount) => ({ amount, currency: 'EUR', scale: 2 });
  const row = (document, reason) => ({ document, vendor: document, invoice_number: '1', reason, groups: [] });
  const report = {
    month: '2026-12', change: 'correction', exportable: true, validation_token: 'seen', unknown_invoices: 2,
    previous: { id: 'run-1', revision: 1, created_at: '2027-01-02', complete: true }, totals: [{ tag: 'House', amount: '70.00', currency: 'EUR' }],
    gaps: [], incomplete: ['Giro: Not recent.'], obsolete: [{ path: '2026-12/Old/a.pdf', withheld: true }],
    items: [{ vendor: 'Acme', invoice_number: '7', paid: money('70.00'), total: money('100.00'), path: '2026-12/House/a.pdf', change: 'changed',
      payments: [{ booking_date: '2026-12-03' }, { booking_date: '2026-12-03' }], other_months: ['2026-11'], missing_groups: [], notes: ['Not confirmed'] }],
    blocked: [row('Blocked', 'Missing tag: House')], skipped: [row('Skipped', 'Reversed')], left_out: [row('Private', 'Tag Private')],
  };
  const calls = [];
  const flat = (node) => node && typeof node === 'object' ? [node, ...node.children.flatMap(flat)] : [node];
  const render = (value) => context.bookingReport(value, null, (...args) => calls.push(args)).filter(Boolean).flatMap(flat);
  const nodes = render(report);
  const text = nodes.filter((x) => typeof x === 'string').join(' ');
  for (const part of ['Giro: Not recent.', '70.00 EUR', '100.00 EUR', '2026-11', 'Not confirmed', 'Missing tag: House', 'Reversed', 'Tag Private', '2026-12/Old/a.pdf', 'not named in the package', '2 more paid invoices or refunded credit notes']) assert.ok(text.includes(part), part);
  const press = (all, label) => all.find((x) => x?.tag === 'button' && x.children.includes(label)).attrs.onclick();
  press(nodes, 'Export correction to folder');
  press(nodes, 'Repeat revision 1 as ZIP');
  assert.deepEqual(calls.map(([, output, repeat]) => [output, repeat]), [['folder', null], ['zip', 'run-1']]);
  assert.equal(calls[0][0].validation_token, 'seen');
  const empty = render({ ...report, change: 'new', previous: null, exportable: false, items: [], blocked: [] });
  assert.ok(!empty.some((x) => x?.tag === 'button'));
});

test('the history of booking months says what needs a person', () => {
  const h = (tag, attrs, ...children) => ({ tag, attrs, children: children.flat(Infinity).filter((x) => x != null && x !== false) });
  const context = vm.createContext({ ...require('./language.cjs'), h, fmtDate: (x) => x, fmtTime: (x) => x });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('const BOOKING_JOB'), source.indexOf('function bookingReport')), context);
  const run = { id: 'run-1', revision: 1, created_at: 'then', invoices: 1, complete: true, folder: 'then', incomplete: [] };
  const job = (status, problems = []) => ({ status, problems, next_attempt: 'later' });
  const pressed = [];
  const months = [
    { month: '2026-12', job: job('needs_review', ['1 invoice is blocked']), changed: null, revisions: [] },
    { month: '2026-11', job: job('complete'), changed: true, revisions: [run] },
    { month: '2026-10', job: job('complete'), changed: false, revisions: [{ ...run, incomplete: ['Giro: Not recent.'] }] },
    { month: '2026-09', job: job('empty'), changed: false, revisions: [] },
    { month: '2026-08', job: null, changed: false, revisions: [{ ...run, folder: null }, { ...run, folder: null, unknown_channel: true }] },
  ];
  const flat = (node) => node && typeof node === 'object' ? [node, ...node.children.flatMap(flat)] : [node];
  const nodes = context.bookingHistory({ schedule: { paused: false }, next: { month: '2027-01', date: '2027-02-05' }, months },
    { retry: (month) => pressed.push(month), open: () => {} }).filter(Boolean).flatMap(flat);
  const pills = nodes.filter((x) => x?.attrs?.class?.startsWith('pill')).map((x) => x.children[0]);
  assert.deepEqual(Array.from(pills), ['Needs your review', 'Changed since the export', 'Exported, incomplete', 'Nothing was paid', 'Exported']);
  const text = nodes.filter((x) => typeof x === 'string').join(' ');
  for (const part of ['2027-01 is exported automatically on 2027-02-05', '1 invoice is blocked', 'Giro: Not recent.', 'downloaded as ZIP', 'folder or ZIP not recorded']) assert.ok(text.includes(part), part);
  const retries = nodes.filter((x) => x?.tag === 'button' && x.children.includes('Try again now'));
  assert.equal(retries.length, 1);
  retries[0].attrs.onclick();
  assert.deepEqual(pressed, ['2026-12']);
  assert.equal(context.bookingHistory({ schedule: null, next: null, months: [] }, {}).length, 0);
});

test('single invoices are not sent to a destination by booking month', () => {
  const { context, dialogs } = harness({});
  let offered;
  context.S.destinations = [{ id: 'folder', enabled: true, name: 'Folder' }, { id: 'months', enabled: true, name: 'Adviser', booking: { group: 'g' } }];
  context.sel = (value, options) => { offered = options.map(([id]) => id); return { value }; };
  context.exportDialog(['a']);
  assert.equal(dialogs.length, 1);
  assert.deepEqual([...offered], ['', 'folder']);
});

test('an export names the destinations whose exporter is not installed', async () => {
  const report = {blocked:[],warnings:[],partial:[],eligible_ids:['ok'],validation_required:false};
  const started = harness(report);
  await started.context.runInvoiceExport({ids:['ok']});
  assert.deepEqual(started.toasts, [['Export started', false]]);
  const missing = harness({...report, unavailable_destinations:[{id:'folder',name:'Archive',error:'The exporter gone is not installed'}]});
  await missing.context.runInvoiceExport({ids:['ok']});
  assert.deepEqual(missing.toasts, [['Export started. Archive: The exporter gone is not installed', true]]);
});
