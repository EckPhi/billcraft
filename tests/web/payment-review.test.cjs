const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
function harness(data) {
  const nodes=[], calls=[];
  const h=(tag,attrs={},...children)=>{
    const node={tag,...attrs,children,value:attrs.value??'',append(...items){this.children.push(...items);},replaceChildren(...items){assert.ok(!items.includes(null),"A browser prints null as text");this.children=items;},setAttribute(k,v){this[k]=v;},addEventListener(){}};
    nodes.push(node); return node;
  };
  const context=vm.createContext({h,inp:(value,attrs={})=>h('input',{value,...attrs}),field:(label,input)=>h('label',{},label,input),sel:(value)=>({value}),Map,atob,TextDecoder,currentOrg:'org',S:{},icon:()=>'',modal:()=>{},toast:()=>{},fail:()=>{},setTimeout:()=>{},
    api:async(method,url,body)=>{if(url.endsWith('/payment-code'))return{problems:['Not tested here.']}; calls.push({method,url,body}); if(method==='PATCH') return {revision:1,fields:body.fields}; return data;}});
  const source=fs.readFileSync('web/app.js','utf8');
  vm.runInContext(source.slice(source.indexOf('function fieldSource('), source.indexOf('function docPane(')),context);
  vm.runInContext(source.slice(source.indexOf('// ---------- payment review ----------'),source.indexOf('// ---------- tags ----------')),context);
  return {context,nodes,calls};
}
const candidate=(value,state='value')=>({raw:value,value,state,evidence:{page:1,quote:value}});
const data=()=>({status:'completed',enabled:true,key_configured:true,review:{revision:0,fields:{}},comparisons:{p:{amount:'conflict'}},analysis:{classification:'standalone_slip',instructions:[{id:'p',evidence:{page:1},printed:{amount:candidate('12.30'),reference:candidate('','blank')},qr:{amount:candidate('15.00')},warnings:[]}],warnings:[]}});

test('loads evidence and conflicts without changing invoice or export state',async()=>{
  const app=harness(data()); app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  assert.ok(app.nodes.some(n=>n.children.includes('Different values')));
  assert.ok(app.nodes.some(n=>n.children.includes('Unverified same-page comparison. Check whether the QR belongs to this slip before using either source.')));
  assert.ok(app.nodes.some(n=>n.children.includes('Blank')));
  assert.deepEqual(app.calls.map(c=>c.method),['GET']);
});
test('the Inbox shows payment values that are only printed',async()=>{
  const response=data(); response.analysis.instructions[0].qr={};
  const app=harness(response);
  const section=app.context.paymentPanel({id:'doc',status:'pending'}); await section.paymentReady;
  // A null among the nodes fails the check in replaceChildren, and the panel shows the error instead.
  assert.equal(section.textContent,undefined);
  assert.ok(app.nodes.some(n=>n.children.includes('What the document says')));
});
test('Inbox bank details are only saved after a person confirmed them',async()=>{
  const response=data();
  response.analysis.instructions=[{id:'p',evidence:{page:1},printed:{payee:candidate('Seller'),iban:candidate('AT611904300234573201')},qr:{iban:candidate('AT61 1904 3002 3457 3201')},warnings:[]}];
  const app=harness(response);
  const section=app.context.paymentPanel({id:'doc',status:'pending'}); await section.paymentReady;
  assert.ok(app.nodes.some(n=>n.tag==='dd'&&n.children.includes('AT61 1904 3002 3457 3201')));
  assert.equal(await section.savePayment(),true);
  assert.deepEqual(app.calls.map(c=>c.method),['GET']);
  const confirm=app.nodes.find(n=>n.children.includes('Confirm account'));
  response.review={revision:1,fields:{payee:'Seller',iban:'AT611904300234573201'}};
  await confirm.onclick({currentTarget:confirm,target:confirm});
  const patch=app.calls.find(c=>c.method==='PATCH');
  assert.deepEqual({...patch.body.fields},{payee:'Seller',iban:'AT611904300234573201'});
  assert.equal(patch.body.adoptions.iban.instruction_id,'p');
  await new Promise(setImmediate);
  assert.ok(app.nodes.some(n=>n.children.includes('Confirmed')));
});
test('different bank details in one document cannot be confirmed at once',async()=>{
  const app=harness(data());
  const section=app.context.paymentPanel({id:'doc',status:'pending'}); await section.paymentReady;
  assert.ok(app.nodes.some(n=>n.children.some(c=>/different values for Amount to pay/.test(c))));
  assert.ok(!app.nodes.some(n=>n.children.some(c=>/^Confirm/.test(c))));
});
const instruction=(id,printed,qr={})=>({id,evidence:{page:1},printed,qr,warnings:[]});
const A='AT611904300234573201', B='DE89370400440532013000';
async function inboxPanel(instructions,fields={}) {
  const response=data(); response.comparisons={}; response.analysis.instructions=instructions; response.review={revision:0,fields};
  const app=harness(response);
  const section=app.context.paymentPanel({id:'doc',status:'pending'}); await section.paymentReady;
  const words=n=>n&&typeof n==='object'?(n.children||[]).flat(Infinity).map(words).join(' '):String(n??'');
  return {app,section,summary:()=>words(section.children[0])};
}
test('typed bank details are neither hidden nor replaced by Confirm',async()=>{
  const {app,section,summary}=await inboxPanel([instruction('p',{iban:candidate(A)})]);
  assert.match(summary(),/Confirm account/);
  const iban=app.nodes.find(n=>n['aria-label']==='Your IBAN');
  iban.value=B; iban.oninput();
  assert.match(summary(),/DE89 3704/); assert.doesNotMatch(summary(),/Confirm|AT61/); assert.match(summary(),/Not saved yet/);
  assert.equal(await section.savePayment(),true);
  assert.equal(app.calls.at(-1).body.fields.iban,B);
  assert.match(summary(),/The document shows something else for IBAN/);
  assert.doesNotMatch(summary(),/Confirm account/);
});
test('bank details of different payments are never mixed',async()=>{
  const split=await inboxPanel([instruction('p',{payee:candidate('Seller'),iban:candidate(A)}),instruction('q',{reference:candidate('00123'),amount:candidate('50.00')})]);
  assert.match(split.summary(),/more than one set of payment details/); assert.doesNotMatch(split.summary(),/Confirm|AT61|50\.00/);
  const chosen=await inboxPanel([instruction('p',{iban:candidate(A),bic:candidate('BKAUATWW')}),instruction('q',{iban:candidate(B)})],{iban:B});
  assert.match(chosen.summary(),/DE89/); assert.doesNotMatch(chosen.summary(),/BKAUATWW|Confirm account/);
  const twice=await inboxPanel([instruction('p',{iban:candidate(A),reference:candidate('00123')},{iban:candidate(A),reference:candidate('123')})]);
  assert.match(twice.summary(),/different values for Structured reference/);
  const invalid=await inboxPanel([instruction('p',{iban:candidate('AT00','invalid')},{iban:candidate(A)})]);
  assert.match(invalid.summary(),/could not be read reliably/); assert.doesNotMatch(invalid.summary(),/Confirm/);
  const currency=await inboxPanel([instruction('p',{currency:candidate('EUR')})]);
  assert.match(currency.summary(),/No bank account found/); assert.doesNotMatch(currency.summary(),/Confirm/);
  const both=await inboxPanel([instruction('p',{iban:candidate(A),payee:candidate('Seller')}),instruction('q',{},{iban:candidate(A),amount:candidate('5.00'),currency:candidate('EUR')})]);
  assert.match(both.summary(),/Confirm account.*Seller.*5\.00 EUR/);
});
test('a decided difference is settled, and an unclear printed account blocks Confirm',async()=>{
  const twoAmounts=[instruction('p',{iban:candidate(A),payee:candidate('Seller GmbH'),amount:candidate('12.30')},{iban:candidate(A),payee:candidate('SELLER GMBH'),amount:candidate('15.00')})];
  assert.match((await inboxPanel(twoAmounts)).summary(),/different values for Amount to pay\./);
  const amount=await inboxPanel(twoAmounts,{amount:'15.00'});
  assert.match(amount.summary(),/Confirm account/); assert.match(amount.summary(),/AT61/); assert.doesNotMatch(amount.summary(),/different values/);
  assert.doesNotMatch((await inboxPanel(twoAmounts,{amount:'15.00',iban:A})).summary(),/different values/);
  const printed=await inboxPanel([instruction('p',{iban:{...candidate(B,'unsupported'),value:null}},{iban:candidate(A)})]);
  assert.match(printed.summary(),/could not be read reliably/); assert.doesNotMatch(printed.summary(),/Confirm/);
  const comma=await inboxPanel([instruction('p',{iban:candidate(A),amount:candidate('1234.56')})],{iban:A,amount:'1.234,56'});
  assert.doesNotMatch(comma.summary(),/something else/);
});
test('a decision picks one of two payments to the same account',async()=>{
  const slips=[instruction('p',{iban:candidate(A),reference:candidate('R1')}),instruction('q',{iban:candidate(A),reference:candidate('R2'),amount:candidate('50.00')})];
  const first=await inboxPanel(slips,{reference:'R1'});
  assert.match(first.summary(),/Confirm account/); assert.doesNotMatch(first.summary(),/50\.00|R2/);
  const neither=await inboxPanel(slips,{reference:'R3'});
  assert.match(neither.summary(),/different values for Structured reference/); assert.doesNotMatch(neither.summary(),/Confirm account/);
});
test('a decided amount does not hide a second account',async()=>{
  const slip=[instruction('p',{iban:candidate(A),amount:candidate('12.30')},{iban:candidate(B),amount:candidate('15.00')})];
  const {summary}=await inboxPanel(slip,{amount:'15.00'});
  assert.match(summary(),/different values for IBAN/); assert.doesNotMatch(summary(),/Confirm account/);
  const same=[instruction('p',{iban:candidate(A),amount:candidate('12.30'),payee:candidate('Seller')},{iban:candidate(A),amount:candidate('15.00')})];
  const own=await inboxPanel(same,{amount:'20.00',iban:A});
  assert.match(own.summary(),/something else for Amount to pay/); assert.doesNotMatch(own.summary(),/different values|Confirm account/);
});
test('deciding an unclear amount unblocks Confirm, and only shown values are confirmed',async()=>{
  const slip=[instruction('p',{iban:candidate(A),amount:{...candidate('12.30','unsupported'),value:null}})];
  assert.doesNotMatch((await inboxPanel(slip)).summary(),/Confirm account/);
  assert.match((await inboxPanel(slip,{amount:'50.00'})).summary(),/Confirm account/);
  const {app,section}=await inboxPanel([instruction('p',{iban:candidate(A),amount:candidate('12.30'),currency:candidate('EUR')})],{amount:''});
  const button=app.nodes.findLast(n=>n.children.includes('Confirm account'));
  await button.onclick({currentTarget:button});
  assert.equal(app.calls.at(-1).body.fields.iban,A);
  assert.ok(!('currency' in app.calls.at(-1).body.fields));
  assert.ok(section);
});
test('an account that Save does not store is not shown as pending',async()=>{
  const {app,summary}=await inboxPanel([instruction('p',{iban:candidate(A)})]);
  const amount=app.nodes.find(n=>n['aria-label']==='Your Amount to pay');
  amount.value='5.00'; amount.oninput();
  assert.match(summary(),/Save, then confirm the account/);
});
test('only explicit adoption and save writes the payment endpoint',async()=>{
  const app=harness(data()); app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  const adopt=app.nodes.find(n=>n['aria-label']==='Use printed Amount to pay');
  assert.ok(adopt); adopt.onclick();
  const save=app.nodes.find(n=>n.children.includes('Save payment details'));
  await save.onclick();
  assert.equal(app.calls[1].url,'/api/documents/doc/payment-review');
  assert.equal(app.calls[1].body.fields.amount,'12.30');
  assert.equal(app.calls[1].body.adoptions.amount.instruction_id,'p');
  assert.ok(app.calls.every(c=>!c.url.includes('export')&&!c.url.endsWith('/status')));
});
test('manual draft and clear survive refresh and a late OCR result',async()=>{
  const app=harness(data()); app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  const amount=app.nodes.find(n=>n['aria-label']==='Your Amount to pay');
  amount.value=''; amount.oninput();
  app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  const amounts=app.nodes.filter(n=>n['aria-label']==='Your Amount to pay');
  assert.equal(amounts.at(-1).value,'');
  const save=app.nodes.filter(n=>n.children.includes('Save payment details')).at(-1);
  await save.onclick();
  assert.equal(app.calls.at(-1).body.fields.amount,null);
});

test('stale saves retain the draft and require explicit reconciliation with latest review',async()=>{
  const response=data(); const app=harness(response);
  app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  const amount=app.nodes.find(n=>n['aria-label']==='Your Amount to pay');
  amount.value='17.00'; amount.oninput();
  response.review={revision:2,fields:{amount:'22.00'}};
  app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  const reconcile=app.nodes.find(n=>n.children.includes('Keep draft against this revision'));
  assert.ok(reconcile);
  assert.ok(app.nodes.some(n=>n.tag==='dd'&&n.children.includes('22.00')));
  reconcile.onclick(); await new Promise(setImmediate);
  const save=app.nodes.filter(n=>n.children.includes('Save payment details')).at(-1);
  await save.onclick();
  assert.equal(app.calls.at(-1).body.revision,2);
  assert.equal(app.calls.at(-1).body.fields.amount,'17.00');
});

test('source image fetch includes the selected organization',async()=>{
  const app=harness(data()); const requests=[];
  app.context.fetch=async(url,options)=>{requests.push({url,options});return {ok:true,blob:async()=>({})};};
  app.context.instancePath=url=>'/billcraft'+url;
  app.context.URL={createObjectURL:()=> 'blob:test',revokeObjectURL:()=>{}};
  app.context.paymentSource({id:'doc'},{page:2},'second-org');
  await new Promise(setImmediate);
  assert.equal(requests[0].options.headers['X-Org'],'second-org');
  assert.equal(requests[0].url,'/billcraft/api/documents/doc/payment/pages/2');
});
test('editing a field after adoption removes machine source attribution',async()=>{
  const app=harness(data()); app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  app.nodes.find(n=>n['aria-label']==='Use printed Amount to pay').onclick();
  const input=app.nodes.find(n=>n['aria-label']==='Your Amount to pay'); input.value='21.00'; input.oninput();
  await app.nodes.find(n=>n.children.includes('Save payment details')).onclick();
  assert.equal(app.calls.at(-1).body.adoptions.amount,undefined);
  assert.equal(app.calls.at(-1).body.fields.amount,'21.00');
});

test('edits made in a reopened panel while a save is pending remain unsaved changes',async()=>{
  const response=data(); const app=harness(response);
  let finish; const writes=[];
  app.context.api=async(method,url,body)=>{
    if(url.endsWith('/payment-code')) return {problems:['Not tested here.']};
    if(method==='GET') return response;
    writes.push(body);
    if(writes.length===1) return new Promise(resolve=>{finish=resolve;});
    return {revision:2,fields:body.fields};
  };
  app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  const amount=app.nodes.find(n=>n['aria-label']==='Your Amount to pay'); amount.value='17.00'; amount.oninput();
  const pending=app.nodes.find(n=>n.children.includes('Save payment details')).onclick();
  app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  const next=app.nodes.filter(n=>n['aria-label']==='Your Amount to pay').at(-1); next.value='19.00'; next.oninput();
  finish({revision:1,fields:{amount:'17.00'}}); await pending;
  await app.nodes.filter(n=>n.children.includes('Save payment details')).at(-1).onclick();
  assert.equal(writes[1].revision,1);
  assert.equal(writes[1].fields.amount,'19.00');
});

test('rebasing a dirty field refreshes untouched values changed in another tab',async()=>{
  const response=data(); response.review.fields={payee:'Old'};
  const app=harness(response); app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  const amount=app.nodes.find(n=>n['aria-label']==='Your Amount to pay'); amount.value='17.00'; amount.oninput();
  response.review={revision:2,fields:{payee:'NEW'}};
  app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  app.nodes.find(n=>n.children.includes('Keep draft against this revision')).onclick(); await new Promise(setImmediate);
  assert.equal(app.nodes.filter(n=>n['aria-label']==='Your Payee').at(-1).value,'NEW');
});

test('saved QR adoption reopens the payload and QR region without current analysis',async()=>{
  const response=data(); const instruction=response.analysis.instructions[0];
  instruction.qr.amount.evidence={page:1,quote:'Decoded EPC QR',region:[.6,.3,.9,.6]};
  instruction.qr_code={payload_base64:'ZGF0YQ==',evidence:instruction.qr.amount.evidence};
  response.review.sources={amount:instruction,reference:instruction};
  response.review.source_kinds={amount:'qr',reference:'printed'};
  response.analysis=null;
  const app=harness(response); let opened;
  app.context.paymentSource=(_doc,evidence,_org,payload)=>{opened={evidence,payload};};
  app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
  app.nodes.find(n=>n.children.includes('Saved Amount to pay evidence · page 1')).onclick();
  assert.deepEqual(opened.evidence.region,[.6,.3,.9,.6]);
  assert.equal(opened.evidence.quote,'Decoded EPC QR');
  assert.equal(opened.payload,'ZGF0YQ==');
  app.nodes.find(n=>n.children.includes('Saved Structured reference evidence · page 1')).onclick();
  assert.equal(opened.payload,undefined);
});

test('decoded QR diagnostics open the payload and source with no adoption controls', async () => {
  const response = data();
  response.status = 'disabled';
  response.enabled = false;
  response.key_configured = false;
  response.analysis.instructions = ['unrelated', 'invalid', 'unsupported'].map(status => ({
    id: status,
    evidence: { page: 2 },
    printed: {},
    qr: {},
    qr_code: { status, evidence: { page: 2, region: [.1, .2, .3, .4] }, payload_base64: 'ZGF0YQ==' },
  }));
  response.analysis.instructions.push({
    id: 'unreadable', evidence: { page: 3 }, printed: {}, qr: {},
    qr_code: { status: 'unreadable', evidence: { page: 3 }, payload_base64: null },
  });
  const app = harness(response);
  const opened = [];
  app.context.paymentSource = (...args) => opened.push(args);
  app.context.paymentPanel({ id: 'doc' });
  await new Promise(setImmediate);
  assert.ok(app.nodes.some(n => n.children.includes('Unrelated QR code')));
  const buttons = app.nodes.filter(n => n.children.includes('Inspect QR · page 2'));
  assert.equal(buttons.length, 3);
  for (const button of buttons) button.onclick();
  assert.deepEqual(opened.map(([, evidence, org, payload]) => [evidence.region, org, payload]),
    Array(3).fill([[.1, .2, .3, .4], 'org', 'ZGF0YQ==']));
  app.nodes.find(n => n.children.includes('Page 3')).onclick();
  assert.equal(opened.at(-1)[1].page, 3);
  assert.equal(opened.at(-1)[3], null);
  assert.ok(app.nodes.some(n => n.children.includes('Analyze again')));
  assert.ok(!app.nodes.some(n => n['aria-label']?.startsWith('Use QR')));
});

test('the payload renders as literal text with the original whitespace and Base64', () => {
  const app = harness(data());
  const text = '\n  <b>QR</b>\r\n\nhttps://example.invalid/  \n';
  const encoded = Buffer.from(text).toString('base64');
  app.context.paymentQrPayload(encoded);
  const preview = app.nodes.find(n => n.class?.includes('payment-qr-text'));
  assert.deepEqual(preview.children, [text]);
  assert.equal(preview.html, undefined);
  assert.deepEqual(app.nodes.find(n => n.class?.includes('payment-qr-base64')).children, [encoded]);
});

test('EPC charset declarations are honored and binary payloads still expose Base64', () => {
  const app = harness(data());
  const latin1 = 'BCD\r\n002\r\n2\r\nSCT\r\n\r\nMüller';
  const latin2 = 'BCD\n002\n3\nSCT\n\nŁódź';
  const latin2Bytes = Buffer.concat([Buffer.from('BCD\n002\n3\nSCT\n\n'), Buffer.from([0xa3, 0xf3, 0x64, 0xbc])]);
  assert.equal(app.context.paymentQrText(Buffer.from(latin1, 'latin1').toString('base64')), latin1);
  assert.equal(app.context.paymentQrText(latin2Bytes.toString('base64')), latin2);
  const unknownCharset = 'BCD\n002\nconstructor\nSCT\n\nExample';
  assert.equal(app.context.paymentQrText(Buffer.from(unknownCharset).toString('base64')), unknownCharset);
  for (const encoded of ['/w==', 'YQBi']) {
    assert.equal(app.context.paymentQrText(encoded), null);
    app.context.paymentQrPayload(encoded);
    assert.deepEqual(app.nodes.filter(n => n.class?.includes('payment-qr-base64')).at(-1).children, [encoded]);
  }
  assert.ok(!app.nodes.some(n => n.class?.includes('payment-qr-text')));
});

test('invalid printed suggestions show the raw evidence without offering adoption', async () => {
  const response = data();
  response.analysis.instructions[0].printed.amount = {
    ...candidate('.123,45', 'invalid'),
    value: null,
    evidence: { page: 3, quote: 'Betrag: .123,45' },
  };
  const app = harness(response);
  app.context.paymentPanel({ id: 'doc' });
  await new Promise(setImmediate);
  assert.ok(app.nodes.some(n => n.children.includes('Invalid — check source')));
  assert.ok(app.nodes.some(n => n.children.includes('.123,45')));
  assert.ok(app.nodes.some(n => n.children.includes('Page 3')));
  assert.ok(!app.nodes.some(n => n['aria-label'] === 'Use printed Amount to pay'));
  assert.ok(app.nodes.some(n => n['aria-label'] === 'Use QR Amount to pay'));
});

test('shows printed bank details for an ordinary invoice without labeling them as a slip', async () => {
  const response = data();
  response.analysis.classification = 'ordinary_invoice';
  response.analysis.instructions = [{
    id: 'bank', invoice_text: true, evidence: { page: 1 },
    printed: { bic: candidate('BKAUATWW') }, qr: {},
  }];
  const app = harness(response);
  app.context.paymentPanel({ id: 'doc' });
  await new Promise(setImmediate);
  assert.ok(app.nodes.some((node) => node.children.includes('Invoice — no printed slip detected')));
  assert.ok(app.nodes.some((node) => node.children.includes('Printed on invoice · page 1')));
  assert.ok(app.nodes.some((node) => node['aria-label'] === 'Use printed BIC / SWIFT'));
  assert.deepEqual(app.calls.map((call) => call.method), ['GET']);
});

test('says when the e-invoice data is unreadable or differs from the PDF',async()=>{
  for (const [read, words] of [[{error:'cut off'},/can't be read: cut off/],[{format:'XRechnung',matches:false},/does not show/],[{format:'XRechnung',matches:true},/XRechnung/]]) {
    const app=harness({...data(),e_invoice:read}); app.context.paymentPanel({id:'doc'}); await new Promise(setImmediate);
    assert.ok(app.nodes.some(n=>n.children.some(c=>typeof c==='string'&&words.test(c))));
  }
});
test('a value from the e-invoice data keeps its source and has no page',()=>{
  const {context}=harness(data());
  const source=context.invoiceCandidateSource({value:'1',e_invoice:true,evidence:{page:1}});
  assert.equal(JSON.stringify(context.invoiceSourcePatch(source)),'{"kind":"e_invoice","page":1}');
  const shown=context.fieldSource({id:'d'},source,'Total','org');
  assert.equal(shown.children[0].children[0],'E-invoice');
  assert.equal(shown.children[1],null);
});
