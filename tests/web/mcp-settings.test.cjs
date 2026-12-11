const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function harness(settings = {}) {
  const nodes = [], calls = [], errors = [];
  const h = (tag, attrs = {}, ...children) => {
    const node = { tag, ...attrs, children, value: attrs.value ?? '' };
    nodes.push(node);
    return node;
  };
  const context = vm.createContext({
    S: { settings: { schedule: { enabled: false, every_hours: 24, mode: 'smart' }, smtp: {}, ...settings }, state: {} },
    h, inp: (value, attrs) => h('input', { value, ...attrs }), sel: (value) => ({ value }),
    rowItem: (...args) => args, icon: () => null, pdfTextSummary: () => '', apiCredentialsSettings: () => null,
    api: async (method, path, body) => calls.push({ method, path, body: JSON.parse(JSON.stringify(body)) }),
    reload: async () => {}, render: () => {}, toast: () => {}, fail: (e) => errors.push(e.message),
  });
  const source = fs.readFileSync('web/app.js', 'utf8');
  vm.runInContext(source.slice(source.indexOf('function serverSettings()'), source.indexOf('// ---------- plugins ----------')), context);
  context.serverSettings();
  return { nodes, calls, errors, save: () => nodes.find(n => n.tag === 'button' && n.children.includes('Save')).onclick() };
}

test('MCP is unchecked for old settings and saves explicit enablement and port', async () => {
  const app = harness();
  const toggle = app.nodes.find(n => n.type === 'checkbox');
  const port = app.nodes.find(n => n.type === 'number');
  assert.equal(toggle.checked, false);
  assert.equal(port.value, 8979);
  toggle.checked = true;
  port.value = '0';
  await app.save();
  assert.equal(app.calls[0].body.mcp_enabled, true);
  assert.equal(app.calls[0].body.mcp_port, 0);
  assert.deepEqual(app.errors, []);
});

test('disabling MCP saves false and excludes runtime connection secrets', async () => {
  const app = harness({ mcp_enabled: true, mcp_port: 8979, mcp: { running: true, url: 'http://127.0.0.1:8979/mcp', token: 'private' } });
  app.nodes.find(n => n.type === 'checkbox').checked = false;
  await app.save();
  assert.equal(app.calls[0].body.mcp_enabled, false);
  assert.equal('mcp' in app.calls[0].body, false);
});

test('invalid MCP ports do not submit settings', async () => {
  const app = harness();
  app.nodes.find(n => n.type === 'number').value = '65536';
  await app.save();
  assert.equal(app.calls.length, 0);
  assert.equal(app.errors.length, 1);
});
