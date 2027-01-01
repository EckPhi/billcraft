const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const inbox = require('./inbox-harness.cjs');

const found = { percent: 38, total: 69, usual: 50, difference: 19, currency: 'EUR', count: 6 };
const message = '69 EUR is 38 % higher than the last 6 invoices of this vendor. Usually it is 50 EUR, so this is 19 EUR more.';

test('the Inbox shows the usual amount and the difference', () => {
  const app = inbox.harness();
  app.ctx.money = (doc) => doc.amount ? `${doc.amount} ${doc.currency}` : '';
  const pending = (id, extra) => ({ id, invoice_id: id, date: '2026-12-27', status: 'pending', provider: 'scan', vendor_id: 'v1', ...extra });
  app.S.docs = [pending('a'), pending('b', { price_notice: found })];
  app.ctx.render();
  assert.equal(inbox.text(app.page()).split(message).length, 2);
});

test('the open invoice shows the notice in a box', () => {
  const source = fs.readFileSync('web/app.js', 'utf8');
  const part = (start, end) => source.slice(source.indexOf(start), source.indexOf(end, source.indexOf(start)));
  const context = vm.createContext({ ...require('./language.cjs'),
    money: (doc) => `${doc.amount} ${doc.currency}`,
    h: (tag, attrs, ...children) => ({ tag, attrs, children }),
  });
  vm.runInContext(`${part('function priceNote(', '/** Why BillCraft')}\n${part('const priceNotice =', '/** Shows a document')}\nthis.priceNotice = priceNotice;`, context);
  assert.equal(inbox.text(context.priceNotice({ id: 'a', price_notice: found })), `Higher than usual${message}`);
  assert.equal(context.priceNotice({ id: 'b' }), null);
});
