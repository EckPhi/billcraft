const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const walk = (node) => Array.isArray(node) ? node.flatMap(walk) : node && typeof node === 'object' ? [node, ...node.children.flatMap(walk)] : [];
const text = (tree) => walk(tree).flatMap((node) => node.children.filter((child) => typeof child === 'string')).join(' ');
const h = (tag, attrs = {}, ...children) => ({ tag, attrs: attrs || {}, isConnected: true, children: children.flat(Infinity),
  replaceChildren(...nodes) { this.children = nodes.flat(Infinity); } });
const ready = (extra) => ({ problems: [], notes: [], status: 'unpaid', doubt: null, image: 'data:image/svg+xml;base64,AA',
  transfer: { payee: 'Example', iban: 'AT611904300234573201', bic: null, amount: '15.00', reference: 'TEST-001', remittance: null }, ...extra });
const settled = () => new Promise(setImmediate);

function harness() {
  const dialogs = [], answers = [], errors = [];
  const context = vm.createContext({ ...require('./language.cjs'), h, currentOrg: 'org', fail: (error) => errors.push(error.message),
    modal: (title, body) => dialogs.push({ title, body }),
    api: (method, path) => new Promise((resolve, reject) => answers.push({ method, path, resolve, reject })) });
  const cut = (from, to) => source.slice(source.indexOf(from), source.indexOf(to, source.indexOf(from)));
  vm.runInContext(cut('const ERP_PAYMENT_DOUBT', '\n};') + '\n};\n' + cut('const paymentCodes = ', '\nfunction paymentQrText('), context);
  const code = context.paymentCode({ id: 'a b' });
  const button = () => walk(code.element).find((node) => node.tag === 'button');
  const click = async () => { const pressed = button(); const done = pressed.attrs.onclick({ currentTarget: pressed }); await settled(); return done; };
  return { context, code, answers, dialogs, errors, button, click };
}

test('an invoice without a code says why', async () => {
  const { code, answers, button } = harness();
  code.update(false);
  assert.deepEqual([answers[0].method, answers[0].path], ['GET', '/api/documents/a%20b/payment-code']);
  answers[0].resolve({ problems: ['The payee is missing.', 'The BIC is missing.'] });
  await settled();
  assert.match(text(code.element), /No QR code to pay: The payee is missing\. The BIC is missing\./);
  assert.equal(button(), undefined);
});

test('the code opens with fresh values next to it', async () => {
  const { code, answers, dialogs, click } = harness();
  code.update(false);
  answers[0].resolve(ready());
  await settled();
  click();
  await settled();
  answers[1].resolve(ready({ status: 'partial', notes: ['Only the open amount.'] }));
  await settled();
  const [dialog] = dialogs;
  assert.equal(walk(dialog.body).find((node) => node.tag === 'img').attrs.src, 'data:image/svg+xml;base64,AA');
  assert.match(text(dialog.body), /Payee Example IBAN AT61 1904 3002 3457 3201 Amount 15\.00 EUR Reference TEST-001/);
  assert.match(text(dialog.body), /already paid.*Only the open amount/);
  assert.doesNotMatch(text(dialog.body), /does not know|BIC|null/);
});

test('an invoice that was paid in the meantime opens no code', async () => {
  const { code, answers, dialogs, button, click } = harness();
  code.update(false);
  answers[0].resolve(ready());
  await settled();
  click();
  await settled();
  answers[1].resolve({ problems: ['The invoice is paid.'] });
  await settled();
  assert.equal(dialogs.length, 0);
  assert.equal(button(), undefined);
  assert.match(text(code.element), /The invoice is paid/);
});

test('a redrawn page shows the last answer until the next one is here', async () => {
  const { context, code, answers, button } = harness();
  code.update(false);
  answers[0].resolve(ready());
  await settled();
  const redrawn = context.paymentCode({ id: 'a b' }), other = context.paymentCode({ id: 'c' });
  redrawn.update(false);
  other.update(false);
  assert.match(text(redrawn.element), /Show QR code to pay/);
  assert.equal(text(other.element), '');
  answers[1].resolve({ problems: ['The invoice is paid.'] });
  await settled();
  assert.match(text(redrawn.element), /The invoice is paid/);
  assert.ok(button());
});

test('an unknown payment status is named', () => {
  const { context } = harness();
  const shown = (doubt) => text(context.paymentCodeContent(ready({ status: 'unknown', doubt })));
  assert.match(shown(null), /does not know whether this invoice is already paid\. Check it before you pay/);
  assert.match(shown('stale'), /does not know.*bank data is not recent/);
});

test('values that are not saved get no code, also if an earlier answer comes late', async () => {
  const { code, answers, button } = harness();
  code.update(false);
  code.update(true);
  answers[0].resolve(ready());
  await settled();
  assert.equal(button(), undefined);
  assert.match(text(code.element), /Save the payment details/);
  code.update(false);
  answers[1].resolve(ready());
  await settled();
  assert.ok(button());
});

test('a change while the dialog loads stops it', async () => {
  const { code, answers, dialogs, errors, button, click } = harness();
  code.update(false);
  answers[0].resolve(ready());
  await settled();
  click();
  code.update(true);
  answers[1].resolve(ready());
  await settled();
  assert.equal(dialogs.length, 0);
  assert.equal(button(), undefined);
  code.update(false);
  answers[2].resolve(ready());
  await settled();
  click();
  code.update(true);
  answers[3].reject(new Error('offline'));
  await settled();
  assert.deepEqual(errors, []);
});
