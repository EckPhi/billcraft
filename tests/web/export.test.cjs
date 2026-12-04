const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function harness(report) {
  const calls = [], dialogs = [];
  const context = vm.createContext({
    S: { destinations: [{id:'folder',enabled:true}], ui:{} },
    api: async (method, url, body) => { calls.push({url,body}); return url.endsWith('export-validation') ? report : {...report, validation_required:false, queued:true}; },
    modal: (title, body, actions) => dialogs.push({title,body,actions}),
    h: (...args) => args, field: (...args) => args, sel: () => ({value:'folder'}),
    toast: () => {}, setTimeout: () => {}, reload: async () => {}, render: () => {}, fmtDate: x => x,
  });
  const source = fs.readFileSync('web/app.js','utf8');
  vm.runInContext(source.slice(source.indexOf('function exportDialog('), source.indexOf('// ---------- tags ----------')),context);
  return {context,calls,dialogs};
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
    await dialogs[0].actions.find(x=>x.label==='Open invoices to fix tags').onclick();
    assert.equal(calls.length,1);
    assert.ok(scope.some(x=>x.id==='w'));
  }
});
