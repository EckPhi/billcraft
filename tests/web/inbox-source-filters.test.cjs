const { test } = require('node:test');
const assert = require('node:assert/strict');
const { harness, nodes, text, withClass } = require('./inbox-harness.cjs');

test('Inbox filters by intake source and groups matching invoices by assigned vendor', () => {
  const app = harness();
  assert.deepEqual(app.control().children.map(text), [
    'All sources', 'Email', 'Manual upload', 'Hosting portal', 'Second portal', 'Unavailable integration',
  ]);
  assert.equal(app.rows().length, 6);
  assert.ok(app.rows().every((row) => !/accepted|deleted/.test(row)));

  app.choose('Email');
  assert.deepEqual(app.groups(), ['Hosting Co', 'Unknown vendor']);
  assert.equal(app.rows().length, 2);
  assert.match(app.rows()[0], /email-1.*Email/);
  assert.match(app.rows()[1], /email-2.*Email/);

  app.choose('Manual upload');
  assert.equal(app.rows().length, 1);
  assert.match(app.rows()[0], /upload-1.*Manual upload/);
  assert.deepEqual(app.groups(), ['Hosting Co']);
  app.S.docs.find((d) => d.id === 'upload-1').vendor_id = 'v2';
  app.ctx.render();
  assert.deepEqual(app.groups(), ['Another vendor']);
  assert.match(app.rows()[0], /upload-1.*Manual upload/);

  app.choose('Hosting portal');
  assert.equal(app.rows().length, 1);
  assert.match(app.rows()[0], /portal-1.*Hosting portal/);
  app.choose('Second portal');
  assert.equal(app.rows().length, 1);
  assert.match(app.rows()[0], /portal-2.*Second portal/);

  app.choose('Unavailable integration');
  assert.match(app.rows()[0], /old-portal.*Unavailable integration/);
  app.ctx.currentOrg = 'another-org';
  app.S.docs = [];
  app.S.integrations = [];
  app.ctx.render();
  assert.equal(app.control().value, app.control().children[0].attrs.value);
  assert.match(text(app.page()), /Inbox is empty/);
});

test('filtered Inbox vendor actions require confirmation of their vendor-wide scope', async () => {
  for (const [label, mode] of [['Enable Auto Accept', 'auto_accepted'], ['Always Ignore', 'ignored']]) {
    const app = harness();
    app.choose('Email');
    app.openMenu();
    app.click(label);
    assert.equal(app.requests.length, 0);
    const [confirmation] = app.confirmations;
    assert.equal(confirmation.label, label);
    assert.match(confirmation.message, /all pending (invoices|documents).*Hosting Co.*including.*not shown/);
    if (mode === 'auto_accepted') assert.match(confirmation.message, /queued for automatic export/);
    await confirmation.confirm();
    assert.equal(app.requests.length, 1);
    assert.equal(app.requests[0].method, 'PATCH');
    assert.equal(app.requests[0].path, '/api/vendors/v1');
    assert.equal(app.requests[0].body.acceptance, mode);
  }
});

test('colliding Inbox labels identify each integration and leave the built-in label intact', () => {
  const app = harness();
  app.S.integrations.find((i) => i.id === 'p1').name = 'Portal';
  app.S.integrations.find((i) => i.id === 'p2').name = 'Portal';
  app.S.integrations.push({ id: 'p3', name: 'Email', kind: 'plugin' });
  app.S.docs.push({ id: 'portal-3', invoice_id: 'portal-3', provider: 'portal', integration_id: 'p3', status: 'pending' });
  app.ctx.render();
  const options = Object.fromEntries(app.control().children.map((option) => [option.attrs.value, text(option)]));
  assert.equal(new Set(Object.values(options)).size, Object.keys(options).length);
  assert.equal(options.email, 'Email');
  for (const id of ['p1', 'p2', 'p3']) {
    const label = options[`integration:${id}`];
    assert.match(label, new RegExp(id));
    app.choose(label);
    assert.equal(app.rows().length, 1);
    assert.ok(app.rows()[0].includes(label));
    assert.ok(app.rows()[0].includes(`portal-${id.slice(1)}`));
  }
  app.S.integrations.reverse();
  app.ctx.render();
  assert.deepEqual(Object.fromEntries(app.control().children.map((option) => [option.attrs.value, text(option)])), options);
});

test('a filtered Inbox offers direct review of a new scan and reports duplicates separately', async () => {
  const app = harness();
  app.choose('Email');
  app.ctx.api = async () => ({ id: 'existing', status: 'pending', duplicate: true });
  await app.upload();
  assert.deepEqual(app.notices, ['This scan was already uploaded.']);
  assert.doesNotMatch(text(app.page()), /Review uploaded scan/);

  app.ctx.api = async () => {
    app.S.docs.push({ id: 'new-scan', invoice_id: 'new-scan', provider: 'scan', status: 'pending' });
    return { id: 'new-scan', status: 'pending', duplicate: false };
  };
  await app.upload();
  assert.equal(app.control().value, 'email');
  assert.equal(app.notices.at(-1), 'Scan uploaded.');
  assert.ok(app.rows().every((row) => !row.includes('new-scan')));
  app.click('Review uploaded scan');
  assert.equal(app.control().value, 'manual_upload');
  assert.equal(app.ctx.$('.inbox-review').attrs['data-invoice'], 'new-scan');
  assert.doesNotMatch(text(app.page()), /Review uploaded scan/);
});

test('Inbox source changes retain review drafts and focus the replacement control', () => {
  const app = harness();
  app.openFirst();
  app.choose('Email');
  assert.equal(app.ctx.$('.inbox-review').attrs['data-invoice'], 'email-1');
  assert.match(text(app.ctx.$('.inbox-review')), /Email/);
  assert.equal(app.focused(), app.control());

  app.choose('Manual upload');
  assert.ok(app.retained() > 0);
  assert.equal(app.ctx.$('.inbox-review'), undefined);
  assert.equal(app.focused(), app.control());

  app.openFirst();
  // The open form has the buttons, so the rows do not repeat them.
  assert.equal(nodes(app.page()).filter((n) => n.tag === 'button' && ['Accept', 'Ignore'].includes(text(n))).length, 0);
  app.refuseRetention();
  const previous = app.control().value;
  const select = app.choose('Email');
  assert.equal(select.value, previous);
  assert.equal(app.control(), select);
  assert.equal(app.ctx.$('.inbox-review').attrs['data-invoice'], 'upload-1');
});

test('Inbox keeps the source control available when nothing matches', () => {
  const app = harness();
  app.S.integrations.push({ id: 'empty', name: 'Empty portal', kind: 'plugin' });
  app.ctx.render();
  app.choose('Empty portal');
  assert.equal(app.rows().length, 0);
  assert.match(text(app.page()), /No invoices from this source/);
  app.choose('All sources');
  assert.equal(app.rows().length, 6);

  app.choose('Empty portal');
  app.S.integrations.pop();
  app.ctx.render();
  assert.equal(app.control().value, app.control().children[0].attrs.value);
  assert.equal(app.rows().length, 6);
});
