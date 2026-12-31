// The form helpers of web/app.js for tests without a DOM. The buttons of the title bar call the
// form directly; save-bar.test.cjs tests when a person can press them.
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/app.js', 'utf8');
const helpers = source.slice(source.indexOf('function changesOf('), source.indexOf('function mailServerNotice('));

module.exports = (context) => {
  vm.runInContext(helpers, context);
  Object.assign(context, {
    secretField: (input) => input,
    filePicker: (input) => Object.assign(context.h('span', {}, input), { update() {} }),
    saveBar: (content, options) => {
      context.bar = options;
      const gate = context.testGate(options.connection || (() => null), options.test);
      options.onState?.(gate.state());
      const testRow = options.test ? context.h('button', { onclick: gate.test }, options.testLabel || 'Test connection') : null;
      return Object.assign(context.h('div', {}, options.save ? context.h('button', { onclick: options.save }, 'Save') : null), { gate, testRow });
    },
  });
};
