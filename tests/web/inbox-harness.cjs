// The Inbox page of web/app.js with a minimal document around it.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const nodes = (node) => !node ? [] : node && typeof node === 'object'
  ? [node, ...node.children.flatMap(nodes)] : [];
const text = (node) => node && typeof node === 'object'
  ? node.children.map(text).join('') : String(node ?? '');
const withClass = (node, name) => node.attrs.class?.split(' ').includes(name);

function harness() {
  let page;
  let menu;
  let canRetain = true;
  let retained = 0;
  let focused;
  const confirmations = [];
  const requests = [];
  const notices = [];
  const h = (tag, attrs, ...children) => ({
    tag, attrs, children: children.flat(Infinity),
    append(...items) { this.children.push(...items); },
    setAttribute(key, value) { this.attrs[key] = value; },
    focus() { focused = this; },
  });
  const doc = (id, provider, integration_id, vendor_id = 'v1', extra = {}) => ({
    id, invoice_id: id, date: '2026-12-27', status: 'pending', provider, integration_id, vendor_id, ...extra,
  });
  const S = {
    state: {},
    integrations: [
      { id: 'm1', name: 'Work mail', kind: 'email' },
      { id: 'm2', name: 'Personal mail', kind: 'email' },
      { id: 'p1', name: 'Hosting portal', kind: 'plugin', plugin_id: 'portal' },
      { id: 'p2', name: 'Second portal', kind: 'plugin', plugin_id: 'portal' },
    ],
    vendors: [{ id: 'v1', name: 'Hosting Co' }, { id: 'v2', name: 'Another vendor' }],
    docs: [
      doc('email-1', 'email', 'm1'), doc('email-2', 'email', 'm2', null),
      doc('upload-1', 'scan', null), doc('portal-1', 'portal', 'p1'),
      doc('portal-2', 'portal', 'p2', 'v2'), doc('old-portal', 'portal', 'removed', null),
      doc('accepted', 'scan', null, 'v1', { status: 'accepted' }),
      doc('deleted', 'email', 'm1', 'v1', { deleted_at: '2026-12-27' }),
    ],
  };
  let confirm;
  const ctx = vm.createContext({ ...require('./language.cjs'),
    ...require('./roles.cjs'),
    S, currentOrg: 'org', h, fmtDate: (date) => date, money: () => '',
    popup(anchor, content) { menu = h('div', {}, content); return () => { menu = null; }; },
    avatar() {}, vendorWebsite() {}, newEmailIntegration() {},
    confirmBox(title, message, label, confirm) { confirmations.push({ title, message, label, confirm }); },
    async api(method, path, body) { requests.push({ method, path, body }); },
    async reload() {},
    async answerReminder(id, body, done) { requests.push({ path: `/api/payment-reminders/${id}`, body }); notices.push(done); },
    toast(message) { notices.push(message); },
    FormData: class { append() {} },
    fail(error) { throw error; },
    $(selector, root = page) {
      return nodes(root).find((n) => selector.startsWith('.') ? withClass(n, selector.slice(1)) : n.tag === selector);
    },
    docPane(doc, actions, review, sourceLabel) {
      review.retainDraft = () => { retained += 1; return canRetain; };
      confirm = actions?.confirm;
      return h('section', {}, sourceLabel);
    },
    render() { page = ctx.inboxPage(); },
  });
  vm.runInContext(source.slice(source.indexOf('function sel('), source.indexOf('\n', source.indexOf('function sel('))), ctx);
  vm.runInContext(source.slice(source.indexOf('function pageHead('), source.indexOf('// ---------- collect ----------')), ctx);
  vm.runInContext(source.slice(source.indexOf('const plainIban ='), source.indexOf('// What the invoice says about the seller')), ctx);
  ctx.render();
  const control = () => {
    const select = nodes(page).find((n) => n.tag === 'select');
    assert.ok(select, 'Inbox Source dropdown');
    return select;
  };
  const choose = (label) => {
    const select = control();
    const option = select.children.find((n) => text(n) === label);
    assert.ok(option, label);
    select.value = option.attrs.value;
    select.attrs.onchange({ target: select });
    return select;
  };
  const rows = () => nodes(page).filter((n) => withClass(n, 'inbox-open'));
  return {
    ctx, S, control, choose, confirmations, requests, notices,
    page: () => page, focused: () => focused,
    confirm: () => confirm, retained: () => retained, refuseRetention() { canRetain = false; },
    rows: () => rows().map(text),
    groups: () => nodes(page).filter((n) => withClass(n, 'vendor-block'))
      .map((group) => nodes(group).find((n) => n.tag === 'b').children[0]),
    openFirst() { rows()[0].attrs.onclick({ stopPropagation() {} }); },
    openMenu() { nodes(page).find((n) => withClass(n, 'vendor-menu')).attrs.onclick({ stopPropagation() {}, currentTarget: null }); },
    click(label) { return [...nodes(menu), ...nodes(page)].find((n) => n.tag === 'button' && text(n) === label).attrs.onclick(); },
    async upload() {
      const input = nodes(page).find((n) => n.tag === 'input' && n.attrs.type === 'file');
      input.files = [{}];
      await input.attrs.onchange();
    },
  };
}

module.exports = { harness, nodes, text, withClass };
