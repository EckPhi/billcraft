const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const forms = require('./forms.cjs');

function harness(settings = {}, href = 'http://localhost:8080/') {
  const nodes = [], calls = [], errors = [];
  const h = (tag, attrs = {}, ...children) => {
    const node = { tag, ...attrs, children, value: attrs.value ?? '', append(...added) { children.push(...added); } };
    nodes.push(node);
    return node;
  };
  const context = vm.createContext({ ...require('./language.cjs'),
    URL, location: { href }, currentOrg: 'org',
    S: { settings: { schedule: { enabled: false, every_hours: 24, mode: 'smart' }, smtp: {}, ...settings }, state: {} },
    h, inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value) => ({ value }),
    rowItem: (...args) => args, icon: () => null, pdfTextSummary: () => '', apiCredentialsSettings: () => null,
    api: async (method, path, body) => calls.push({ method, path, body: JSON.parse(JSON.stringify(body)) }),
    reload: async () => {}, render: () => {}, toast: () => {}, fail: (e) => errors.push(e.message),
  });
  vm.runInContext(fs.readFileSync('web/paths.js', 'utf8'), context);
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function mailServerForm('), source.indexOf('// ---------- plugins ----------')), context);
  forms(context);
  context.serverSettings();
  return { nodes, calls, errors, save: () => nodes.find(n => n.tag === 'button' && n.children.includes('Save')).onclick() };
}

test('MCP is unchecked for old settings and has no separate port control', async () => {
  const app = harness({ mcp_port: 8979 });
  const toggle = app.nodes.find(n => n.type === 'checkbox');
  assert.equal(toggle.role, 'switch');
  assert.equal(app.nodes.filter(n => n.role === 'switch').length, 3);
  assert.equal(toggle.checked, false);
  assert.equal(app.nodes.filter(n => n.type === 'number').length, 2);
  toggle.checked = true;
  await app.save();
  assert.equal(app.calls[0].body.mcp_enabled, true);
  assert.deepEqual(app.calls[0].body, { mcp_enabled: true }, 'only what changed');
  assert.deepEqual(app.errors, []);
});

test('disabling MCP saves false and excludes runtime connection secrets', async () => {
  const app = harness({ mcp_enabled: true, mcp_port: 8979, mcp: { running: true, url: 'http://127.0.0.1:8979/mcp', token: 'private' } });
  app.nodes.find(n => n.type === 'checkbox').checked = false;
  await app.save();
  assert.equal(app.calls[0].body.mcp_enabled, false);
  assert.deepEqual(app.calls[0].body, { mcp_enabled: false });
});

test('MCP client URL follows the public web origin and reverse proxy prefix', () => {
  const app = harness({ mcp_enabled: true, mcp: { running: true, url: '/mcp', token: 'private' } },
    'https://bills.example/apps/billcraft/#/settings/server');
  const config = JSON.parse(app.nodes.find(n => n.tag === 'textarea').value);
  assert.equal(config.mcpServers['billcraft-plugins'].url, 'https://bills.example/apps/billcraft/mcp');
  assert.equal(config.mcpServers['billcraft-plugins'].headers.Authorization, 'Bearer private');
});

test('a new mail password is sent together with the server that the page shows', async () => {
  const app = harness({ smtp: { host: 'smtp.example.com', port: 465, username: 'me', password: '********', from: 'me@example.com', security: 'tls' } });
  app.nodes.find(n => n['aria-label'] === 'Password').value = 'marker';
  await app.save();
  assert.deepEqual(app.calls[0].body.smtp, { host: 'smtp.example.com', port: 465, username: 'me', password: 'marker', security: 'tls' });
});
