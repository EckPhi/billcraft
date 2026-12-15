const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const vm=require('node:vm');
function harness(settings) {
  const nodes=[],calls=[];
  const h=(tag,attrs={},...children)=>{const n={tag,...attrs,value:attrs.value??'',children,append(...x){this.children.push(...x);},replaceChildren(...x){this.children=x;}};nodes.push(n);return n;};
  const context=vm.createContext({h,icon:()=>'',inp:(v,a)=>h('input',{value:v,...a}),sel:(v,options,attrs)=>h('select',{value:v,options,...attrs}),rowItem:(...x)=>x,fail:()=>{},
    api:async(method,url,body)=>{calls.push({method,url,body});return method==='GET'?settings:{};}});
  const source=fs.readFileSync('web/app.js','utf8');
  vm.runInContext(source.slice(source.indexOf('function paymentOcrSettings()'),source.indexOf('function apiCredentialsSettings()')),context);
  context.paymentOcrSettings();
  return {nodes,calls};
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
