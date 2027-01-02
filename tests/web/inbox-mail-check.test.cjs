const { test } = require('node:test');
const assert = require('node:assert/strict');
const { harness, nodes, text } = require('./inbox-harness.cjs');

const mail = (id, verdict, reason = '', extra = {}) => ({
  id, invoice_id: '', date: '2026-12-27', status: 'pending', provider: 'email', integration_id: 'm1', vendor_id: 'v1',
  metadata: { file_name: `${id}.pdf` }, email: { subject: id, check: verdict && { verdict, reason } }, ...extra,
});
const withMail = (docs) => {
  const app = harness();
  app.S.docs = docs;
  app.ctx.render();
  return app;
};
const terms = () => mail('terms', 'not_invoice', 'It is headed “AGB”, so it looks like terms and conditions.');

test('PDFs that are probably no invoices have their own Inbox view with the reason', () => {
  const app = withMail([mail('bill', 'invoice'), terms(), mail('old', null)]);
  assert.equal(app.rows().length, 2);
  assert.ok(app.rows().every((row) => !row.includes('terms')));
  app.click('Probably not an invoice (1)');
  assert.equal(app.rows().length, 1);
  assert.match(app.rows()[0], /terms.*looks like terms and conditions/);
  app.click('To review (2)');
  assert.equal(app.rows().length, 2);
});

test('the views are absent while there is nothing to separate', () => {
  const app = withMail([mail('bill', 'invoice')]);
  assert.doesNotMatch(text(app.page()), /Probably not an invoice/);
});

test('an Inbox with only such PDFs says so and opens their view', () => {
  const app = withMail([terms()]);
  assert.equal(app.rows().length, 0);
  assert.match(text(app.page()), /No invoices to review/);
  app.click('Probably not an invoice (1)');
  assert.equal(app.rows().length, 1);
});

test('one click moves a PDF back to the invoices', async () => {
  const app = withMail([mail('bill', 'invoice'), terms()]);
  app.click('Probably not an invoice (1)');
  app.ctx.reload = async () => { app.S.docs[1].email.check = { verdict: 'invoice', by_person: true }; };
  const button = nodes(app.page()).find((n) => n.tag === 'button' && text(n) === 'It is an invoice');
  await button.attrs.onclick({ stopPropagation() {} });
  assert.equal(app.requests[0].method, 'POST');
  assert.equal(app.requests[0].path, '/api/documents/terms/is-invoice');
  assert.match(text(app.page()), /No PDFs here/);
  app.click('To review (2)');
  assert.equal(app.rows().length, 2);
});

test('uncertain and unchecked PDFs stay with the invoices and say why', () => {
  const app = withMail([mail('letter', 'uncertain', 'The PDF has no readable text.'), mail('new', 'waiting')]);
  assert.match(app.rows()[0], /Not sure if it is an invoice.*no readable text/);
  assert.match(app.rows()[1], /Checking if it is an invoice/);
});

test('vendor actions confirm when the view hides PDFs of the vendor', async () => {
  const app = withMail([mail('bill', 'invoice'), terms()]);
  app.openMenu();
  app.click('Always Ignore');
  assert.equal(app.requests.length, 0);
  assert.match(app.confirmations[0].message, /ignore all pending documents.*Hosting Co.*not shown/);
  app.openMenu();
  app.click('Enable Auto Accept');
  assert.match(app.confirmations[1].message, /not sure about stay in the Inbox/);
  app.ctx.api = async () => ({ ok: true, accepted: 1, waiting: 1 });
  await app.confirmations[1].confirm();
  assert.match(app.notices.at(-1), /accepted automatically from now on.*1 PDF stays in the Inbox/);
});

test('an invoice with another IBAN says so until the vendor has it', async () => {
  const bill = mail('bill', 'invoice');
  bill.email.check.ibans = ['DE89370400440532013000'];
  const app = withMail([bill]);
  assert.doesNotMatch(app.rows()[0], /IBAN/, 'the vendor has none saved');
  app.S.vendors[0].iban = 'AT611904300234573201';
  app.ctx.render();
  assert.match(app.rows()[0], /another IBAN than the one saved for Hosting Co/);
  app.ctx.api = async () => ({ ok: true, accepted: 0, waiting: 0, other_iban: 1 });
  app.openMenu();
  await app.click('Enable Auto Accept');
  assert.match(app.notices.at(-1), /1 invoice stays in the Inbox, because its IBAN is not saved for the vendor/);
  app.S.vendors[0].other_accounts = [{ iban: 'DE89370400440532013000', bic: '' }];
  app.ctx.render();
  assert.doesNotMatch(app.rows()[0], /IBAN/);
});

test('a finished check is drawn once the page is free again', async () => {
  const fs = require('node:fs');
  const vm = require('node:vm');
  const source = fs.readFileSync('web/app.js', 'utf8');
  let draws = 0;
  let verdict = 'waiting';
  const ctx = vm.createContext({ ...require('./language.cjs'),
    ...require('./roles.cjs'),
    S: { docs: [mail('a', 'waiting')] }, inboxView: { reviewing: false }, $: () => null,
    document: { activeElement: { tagName: 'SELECT' } },
    async reload() { ctx.S.docs = [mail('a', verdict)]; }, render() { draws += 1; },
  });
  vm.runInContext(source.slice(source.indexOf('const waitsForMailCheck'), source.indexOf('async function poll(')), ctx);
  await ctx.refreshMailChecks();
  verdict = 'invoice';
  await ctx.refreshMailChecks();
  assert.equal(draws, 0);
  ctx.document.activeElement = null;
  await ctx.refreshMailChecks();
  await ctx.refreshMailChecks();
  assert.equal(draws, 1);
});

test('emails without an invoice file say why and can be dismissed', async () => {
  const world = harness();
  assert.doesNotMatch(text(world.page()), /Emails without/);
  world.S.missedMails = [
    { id: 'a', from_name: 'Shop', from_address: 'billing@shop.example', subject: 'Rechnung 7', date: '2026-12-01', reason: { kind: 'link' } },
    { id: 'b', from_name: '', from_address: 'office@shop.example', subject: '', date: '2026-12-01', reason: { kind: 'file', name: 'docs.zip' } },
  ];
  world.ctx.render();
  assert.match(text(world.page()), /Emails without an invoice file \(2\).*Shop · Rechnung 7.*does not open links.*office@shop.example · No subject.*“docs.zip”/);
  await world.click('Dismiss');
  assert.equal(world.requests.at(-1).path, '/api/missed-mails/a/dismiss');
  // Also with an empty Inbox.
  world.S.docs = [];
  world.ctx.render();
  assert.match(text(world.page()), /Emails without an invoice file.*Inbox is empty/);
});

test('the Inbox names an earlier decision that was used', () => {
  const remembered = 'You said that “a.pdf” is an invoice. This one has the same heading.';
  const app = withMail([mail('one', 'invoice'), mail('two', 'uncertain', 'It is headed “Mahnung”.')]);
  app.S.docs[0].email.check.remembered = remembered;
  app.S.docs[1].email.check.remembered = remembered;
  app.ctx.render();
  assert.match(app.rows()[0], /“a.pdf” is an invoice/);
  assert.match(app.rows()[1], /Mahnung.*“a.pdf” is an invoice/);
});

test('a PDF that BillCraft is not sure about can be confirmed in its review', async () => {
  const app = withMail([mail('letter', 'uncertain', 'It prints a total.')]);
  app.openFirst();
  app.ctx.api = async (method, path) => { app.requests.push({ method, path }); return { remembered: true }; };
  const reloaded = [];
  app.ctx.reload = async (...keys) => { reloaded.push(...keys); };
  const choice = (label) => nodes(app.confirm()).find((n) => n.tag === 'button' && text(n) === label);
  await choice('It is an invoice').attrs.onclick();
  assert.ok(reloaded.includes('vendors'), 'the vendor dialog shows the decision');
  assert.equal(app.requests.at(-1).path, '/api/documents/letter/is-invoice');
  assert.match(app.notices.at(-1), /Saved as an invoice. BillCraft remembers this for/);
});

test('an accepted document does not say that it is being checked', () => {
  const app = harness();
  assert.match(text(app.ctx.mailCheckNote(mail('new', 'waiting'))), /Checking/);
  assert.equal(app.ctx.mailCheckNote(mail('old', 'waiting', '', { status: 'accepted' })), null);
});

test('a payment reminder has its own badge, and an unclear one asks', async () => {
  const reminder = (id, verdict, found) => mail(id, verdict, 'It is headed “Mahnung”.', { email: { subject: id, check: { verdict, reason: 'It is headed “Mahnung”.', reminder: found } } });
  const app = withMail([reminder('sure', 'not_invoice', { level: 'second', deadline: '2026-12-15' }), reminder('maybe', 'not_invoice', { unsure: true }), reminder('no', 'not_invoice', { rejected: true })]);
  app.click('Probably not an invoice (3)');
  const [sure, maybe, no] = app.rows();
  assert.match(sure, /Payment reminder.*Second reminder · pay by 2026-12-15/);
  assert.doesNotMatch(sure, /It is a payment reminder/);
  assert.match(maybe, /It may be a payment reminder/);
  assert.equal(nodes(app.page()).filter((n) => n.tag === 'button' && text(n) === 'It is a payment reminder').length, 1);
  assert.doesNotMatch(no, /payment reminder/i);
  await nodes(app.page()).find((n) => n.tag === 'button' && text(n) === 'It is a payment reminder').attrs.onclick({ stopPropagation() {} });
  assert.equal(app.requests.at(-1).path, '/api/payment-reminders/maybe');
  assert.deepEqual({ ...app.requests.at(-1).body }, { is_reminder: true });
  assert.match(app.notices.at(-1), /listed under Open Issues/);
});
