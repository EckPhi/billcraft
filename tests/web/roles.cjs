// What web/app.js shows an administrator, for tests that load only a part of it.
module.exports = { can: () => true, only: (role, element) => element, editable: (...content) => content,
  may: () => true, opens: () => true, lockedUnless: (allowed, ...content) => content };
