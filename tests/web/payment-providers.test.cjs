const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const vm=require('node:vm');
function harness(settings) {
  const nodes=[],calls=[];
  let focused;
  const h=(tag,attrs={},...children)=>{const n={tag,...attrs,value:attrs.value??'',children,append(...x){this.children.push(...x);},replaceChildren(...x){this.children=x;},focus(){focused=this;}};nodes.push(n);return n;};
  const context=vm.createContext({h,icon:()=>'',inp:(v,a)=>h('input',{value:v,...a}),sel:(v,options,attrs)=>h('select',{value:v,options,...attrs}),rowItem:(...x)=>x,fail:()=>{},
    api:async(method,url,body)=>{calls.push({method,url,body});return method==='GET'?settings:{};}});
  const source=fs.readFileSync('web/app.js','utf8');
  vm.runInContext(source.slice(source.indexOf('function paymentOcrSettings()'),source.indexOf('function apiCredentialsSettings()')),context);
  context.paymentOcrSettings();
  return {nodes,calls,get focused(){return focused;}};
}
test('provider selection exposes only relevant configuration and saves Azure F0',async()=>{
  const app=harness({enabled:false,provider:'mistral',region:'eu',key_env:'BC_MISTRAL_KEY'}); await new Promise(setImmediate);
  const provider=app.nodes.find(n=>n['aria-label']==='OCR provider');
  assert.ok(provider);provider.value='azure';provider.onchange();
  const endpoint=app.nodes.find(n=>n['aria-label']==='Azure resource endpoint');
  assert.ok(endpoint);endpoint.value='https://example.cognitiveservices.azure.com';
  const save=app.nodes.find(n=>n.children.includes('Save recognition settings'));await save.onclick();
  const payload=app.calls.at(-1).body;
  assert.equal(payload.provider,'azure');assert.equal(payload.azure_tier,'f0');
  assert.equal(payload.key_env,'BC_AZURE_DOCUMENT_KEY');
  assert.ok(!JSON.stringify(payload).includes('api_key'));
});
test('Google selection carries processor and credential references',async()=>{
  const app=harness({enabled:true,provider:'google',region:'eu',key_env:'BC_GOOGLE_DOC_AI',google_project:'my-project',google_processor:'abc',google_version:'v1'});await new Promise(setImmediate);
  await app.nodes.find(n=>n.children.includes('Save recognition settings')).onclick();
  assert.equal(app.calls.at(-1).body.provider,'google');
  assert.equal(app.calls.at(-1).body.google_project,'my-project');
  assert.equal(app.calls.at(-1).body.google_processor,'abc');
  assert.equal(app.calls.at(-1).body.google_version,'v1');
  assert.equal(app.calls.at(-1).body.key_env,'BC_GOOGLE_DOC_AI');
});

test('switching away and back retains provider-specific region and key reference',async()=>{
  const app=harness({enabled:true,provider:'google',region:'us',key_env:'BC_GOOGLE_COMPANY_X',google_project:'project',google_processor:'abc'});await new Promise(setImmediate);
  const selector=app.nodes.find(n=>n['aria-label']==='OCR provider');
  selector.value='mistral';selector.onchange();selector.value='google';selector.onchange();
  await app.nodes.find(n=>n.children.includes('Save recognition settings')).onclick();
  assert.equal(app.calls.at(-1).body.region,'us');assert.equal(app.calls.at(-1).body.key_env,'BC_GOOGLE_COMPANY_X');
  assert.equal(app.calls.at(-1).body.azure_endpoint,undefined);
});

test('Docling uses optional credentials and retains monthly cap across provider switches',async()=>{
  const app=harness({enabled:true,provider:'docling',key_env:'',docling_endpoint:'http://localhost:5001',docling_version:'2.0',monthly_page_limit:500});await new Promise(setImmediate);
  const limit=app.nodes.find(n=>n['aria-label']==='Monthly OCR page limit');
  assert.equal(limit.value,500);
  const provider=app.nodes.find(n=>n['aria-label']==='OCR provider');
  provider.value='azure';provider.onchange();provider.value='docling';provider.onchange();
  limit.value='0';await app.nodes.find(n=>n.children.includes('Save recognition settings')).onclick();
  const payload=app.calls.at(-1).body;
  assert.equal(payload.provider,'docling');assert.equal(payload.docling_endpoint,'http://localhost:5001');assert.equal(payload.docling_version,'2.0');
  assert.equal(payload.monthly_page_limit,0);assert.equal(payload.key_env,'');assert.equal(payload.region,undefined);
});
test('monthly page cap rejects fractions and permits blank unlimited',async()=>{
  const app=harness({enabled:false,provider:'mistral',region:'eu',key_env:'BC_MISTRAL_KEY'});await new Promise(setImmediate);
  const limit=app.nodes.find(n=>n['aria-label']==='Monthly OCR page limit');const save=app.nodes.find(n=>n.children.includes('Save recognition settings'));
  limit.value='1.5';await save.onclick();assert.equal(app.calls.length,1);
  limit.value='';await save.onclick();assert.equal(app.calls.at(-1).body.monthly_page_limit,null);
});

test('browser-sanitized invalid numeric input cannot silently remove a cap',async()=>{
  const app=harness({enabled:false,monthly_page_limit:500});await new Promise(setImmediate);
  const limit=app.nodes.find(n=>n['aria-label']==='Monthly OCR page limit');limit.value='';limit.validity={badInput:true};
  await app.nodes.find(n=>n.children.includes('Save recognition settings')).onclick();assert.equal(app.calls.length,1);
});

test('Mistral template supports removing, adding, reordering and restoring factory fields', async () => {
  const org = harness({
    provider: 'mistral', region: 'eu',
    mistral_template_fields: [
      ['invoice_details.due_date', 'Explicit due date'],
      ['items.quantity', 'Line item quantity'],
      ['totals.subtotal', 'Invoice subtotal'],
    ],
  });
  await new Promise(setImmediate);
  const control = (label) => org.nodes.findLast(n => n['aria-label'] === label);
  const button = (label) => org.nodes.findLast(n => n.tag === 'button' && n.children.includes(label));
  control('Remove Line items · Quantity').onclick();
  control('Add Line items · Quantity').onclick();
  control('Move Totals section up').onclick();
  await control('Show response schema').onclick();
  assert.equal(org.calls.at(-1).url, '/api/payment-ocr/template-schema');
  await button('Save recognition settings').onclick();
  assert.deepEqual(Array.from(org.calls.at(-1).body.mistral_template),
    ['totals.subtotal', 'invoice_details.due_date', 'items.quantity']);
  control('Reset to factory defaults').onclick();
  await button('Save recognition settings').onclick();
  assert.equal(org.calls.at(-1).body.mistral_template, null);

  control('OCR provider').value = 'azure';
  control('OCR provider').onchange();
  await button('Save recognition settings').onclick();
  assert.equal(org.calls.at(-1).body.mistral_template, undefined);
});

test('Mistral template keeps focus on the moved section or field at either boundary', async () => {
  const org = harness({
    provider: 'mistral', region: 'eu',
    mistral_template_fields: [
      ['issuer.name', 'Vendor name'],
      ['invoice_details.issue_date', 'Issue date'],
      ['invoice_details.due_date', 'Explicit due date'],
    ],
  });
  await new Promise(setImmediate);
  const control = (label) => org.nodes.findLast(node => node['aria-label'] === label);
  for (const name of ['Invoice details section', 'Invoice details · Due date']) {
    const up = `Move ${name} up`;
    const down = `Move ${name} down`;
    control(up).onclick();
    assert.equal(control(up).disabled, true);
    assert.equal(org.focused, control(down));
    control(down).onclick();
    assert.equal(control(down).disabled, true);
    assert.equal(org.focused, control(up));
  }
});
